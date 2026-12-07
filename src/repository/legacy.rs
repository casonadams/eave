use super::{create_parent, present};
use crate::context::{Context, code};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) fn upgrade(ctx: &Context, force: bool) -> io::Result<i32> {
    if migration_disabled(ctx) {
        return Err(io::Error::other(
            "Unable to upgrade. Paths have been overridden with command line options",
        ));
    }
    let legacy = ctx.home.join(".yadm");
    let configured_work;
    let mut work = ctx.work.as_path();
    let mut submodules = Vec::new();
    let mut acted = false;
    if let Some(repo) = preferred_legacy(ctx, &legacy, "repo.git", Path::is_dir) {
        if present(&ctx.repo)? {
            return Err(io::Error::other(format!(
                "Unable to upgrade. '{}' already exists. Refusing to overwrite it.",
                ctx.repo.display()
            )));
        }
        configured_work = legacy_work(ctx, &repo)?;
        work = configured_work.as_deref().unwrap_or(work);
        submodules = move_legacy_repo(ctx, &repo, work, force)?;
        acted = true;
    }

    let mut renamed_tracked = false;
    // Restore submodules even if another migration encounters an I/O error.
    let file_moves = (|| -> io::Result<i32> {
        let mut result = 0;
        let mut migrate = |source: &Path, target: &Path| -> io::Result<()> {
            if source != target && source.exists() {
                acted = true;
                let (status, tracked) = move_legacy_file(ctx, work, source, target)?;
                renamed_tracked |= status == 0 && tracked;
                if result == 0 {
                    result = status;
                }
            }
            Ok(())
        };
        if let Some(archive) = preferred_legacy(ctx, &legacy, "files.gpg", Path::exists) {
            migrate(&archive, &ctx.archive)?;
        }
        if legacy != ctx.dir {
            for name in ["config", "encrypt", "bootstrap"] {
                migrate(&legacy.join(name), &ctx.dir.join(name))?;
            }
            for hook in legacy_hooks(&legacy)? {
                let target = ctx.dir.join(
                    hook.strip_prefix(&legacy)
                        .expect("hook in legacy directory"),
                );
                migrate(&hook, &target)?;
            }
        }
        Ok(result)
    })();
    let restored = update_submodules(ctx, &ctx.repo, work, &submodules);
    let file_moves = file_moves?;
    let restored = restored?;
    if !acted {
        println!("No legacy paths found. Upgrade is not necessary");
    }
    if renamed_tracked {
        println!(
            "Some tracked files have been renamed. These changes should probably be committed now."
        );
    }
    Ok(if file_moves != 0 {
        file_moves
    } else {
        restored
    })
}

fn move_legacy_repo(
    ctx: &Context,
    repo: &Path,
    work: &Path,
    force: bool,
) -> io::Result<Vec<OsString>> {
    create_parent(&ctx.repo)?;
    println!("Moving {} to {}", repo.display(), ctx.repo.display());
    let git = || git_at(ctx, repo, work);
    if !git()
        .args(["submodule", "absorbgitdirs"])
        .status()?
        .success()
    {
        return Err(io::Error::other(
            "Unable to upgrade. Could not absorb submodule Git directories",
        ));
    }
    // Unlike `submodule status`, foreach visits only populated submodules and
    // lets us retrieve their paths without guessing at whitespace delimiters.
    let initialized = git()
        .args([
            "submodule",
            "--quiet",
            "foreach",
            "printf '%s\\0' \"$sm_path\"",
        ])
        .stderr(Stdio::inherit())
        .output()?;
    if !initialized.status.success() {
        return Err(io::Error::other(
            "Unable to upgrade. Could not list initialized submodules",
        ));
    }
    let submodules: Vec<OsString> = initialized
        .stdout
        .split(|&b| b == 0)
        .filter(|path| !path.is_empty())
        .map(|path| OsStr::from_bytes(path).to_owned())
        .collect();
    for (index, path) in submodules.iter().enumerate() {
        let mut deinit = git();
        deinit.args(["submodule", "deinit"]);
        if force {
            deinit.arg("-f");
        }
        let status = deinit.arg("--").arg(path).status();
        if !status.as_ref().is_ok_and(|status| status.success()) {
            update_submodules(ctx, repo, work, &submodules[..index])?;
            status?;
            return Err(io::Error::other(format!(
                "Unable to upgrade. Could not deinit submodule {}",
                path.to_string_lossy()
            )));
        }
    }
    if let Err(err) = move_repo_dir(repo, &ctx.repo) {
        update_submodules(ctx, repo, work, &submodules)?;
        return Err(err);
    }
    Ok(submodules)
}

fn update_submodules(
    ctx: &Context,
    repo: &Path,
    work: &Path,
    paths: &[OsString],
) -> io::Result<i32> {
    let mut result = 0;
    for path in paths {
        let status = git_at(ctx, repo, work)
            .args(["submodule", "update", "--init", "--recursive", "--"])
            .arg(path)
            .status()?;
        if result == 0 {
            result = code(status);
        }
    }
    Ok(result)
}

fn legacy_work(ctx: &Context, repo: &Path) -> io::Result<Option<PathBuf>> {
    let output = ctx
        .git()
        .env("GIT_DIR", repo)
        .args(["config", "--local", "--null", "--get", "core.worktree"])
        .stderr(Stdio::inherit())
        .output()?;
    if !output.status.success() {
        return if output.status.code() == Some(1) {
            Ok(None)
        } else {
            Err(io::Error::other(
                "Unable to upgrade. Could not determine the legacy work tree",
            ))
        };
    }
    let mut work = output.stdout;
    work.pop(); // Git's -z terminator
    Ok((!work.is_empty()).then(|| repo.join(OsString::from_vec(work))))
}

fn git_at(ctx: &Context, repo: &Path, work: &Path) -> Command {
    let mut git = ctx.git();
    git.env("GIT_DIR", repo)
        .current_dir(work)
        .arg("--literal-pathspecs");
    git
}

fn move_legacy_file(
    ctx: &Context,
    work: &Path,
    source: &Path,
    target: &Path,
) -> io::Result<(i32, bool)> {
    println!("Moving {} to {}", source.display(), target.display());
    create_parent(target)?;
    let tracked = git_at(ctx, &ctx.repo, work)
        .args(["ls-files", "--error-unmatch", "--"])
        .arg(source)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success();
    let status = if tracked {
        git_at(ctx, &ctx.repo, work)
            .args(["mv", "--"])
            .args([source, target])
            .status()?
    } else {
        // POSIX mv provides both the overwrite prompt and cross-filesystem moves.
        Command::new("mv")
            .arg("-i")
            .args([source, target])
            .status()?
    };
    Ok((code(status), tracked))
}

fn move_repo_dir(source: &Path, target: &Path) -> io::Result<()> {
    match fs::rename(source, target) {
        Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
            if !Command::new("mv")
                .args([source, target])
                .status()?
                .success()
            {
                return Err(io::Error::other(
                    "Unable to upgrade. Could not move the repository",
                ));
            }
            Ok(())
        }
        result => result,
    }
}

pub(crate) fn warn_legacy(ctx: &Context) {
    let legacy = ctx.home.join(".yadm");
    if migration_disabled(ctx) || ctx.dir == legacy {
        return;
    }
    let mut paths = vec![
        ctx.dir.join("repo.git"),
        ctx.dir.join("files.gpg"),
        legacy.join("repo.git"),
        legacy.join("bootstrap"),
        legacy.join("config"),
        legacy.join("encrypt"),
    ];
    paths.extend(legacy_hooks(&legacy).unwrap_or_default());
    paths.push(legacy.join("files.gpg"));
    paths.retain(|path| path.exists());
    if !paths.is_empty() {
        eprintln!(
            "\n**WARNING**\n  Legacy yadm paths have been detected.\n\n  Eave uses the yadm 3 paths, which follow the XDG Base Directory Specification.\n  Read more about these changes here:\n\n    https://yadm.io/docs/upgrade_from_2\n    https://yadm.io/docs/upgrade_from_1\n\n  In your environment, the data directory has been resolved to:\n\n    {}\n\n  To remove this warning do one of the following:\n    * Run \"eave upgrade\" to move the yadm data to the new paths. (RECOMMENDED)\n    * Manually move yadm data to new default paths and reinit any submodules.\n    * Specify your preferred paths with --yadm-data and --yadm-archive each execution.\n\n  Legacy paths detected:",
            ctx.data.display()
        );
        for path in paths {
            eprintln!("    * {}", path.display());
        }
        eprintln!("\n***********");
    }
}

fn migration_disabled(ctx: &Context) -> bool {
    ctx.storage_overridden || ctx.data == ctx.dir
}

fn preferred_legacy(
    ctx: &Context,
    legacy: &Path,
    name: &str,
    exists: fn(&Path) -> bool,
) -> Option<PathBuf> {
    [ctx.dir.as_path(), legacy]
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|path| exists(path))
}

fn legacy_hooks(legacy: &Path) -> io::Result<Vec<PathBuf>> {
    let dir = match fs::read_dir(legacy.join("hooks")) {
        Ok(dir) => dir,
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Vec::new());
        }
        Err(err) => return Err(err),
    };
    let mut hooks = Vec::new();
    for entry in dir {
        let entry = entry?;
        let name = entry.file_name();
        if name.as_bytes().starts_with(b"pre_") || name.as_bytes().starts_with(b"post_") {
            hooks.push(entry.path());
        }
    }
    hooks.sort_unstable();
    Ok(hooks)
}
