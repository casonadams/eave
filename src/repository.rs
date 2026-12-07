use crate::context::{Context, code};
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::fs::{self, DirBuilder};
use std::io::{self, BufWriter, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};

pub(crate) enum Bootstrap {
    Skip,
    Ask,
    Run,
}

pub(crate) fn init(ctx: &Context, args: &[OsString], force: bool) -> io::Result<i32> {
    prepare_init_repo(ctx, force)?;
    debug(ctx, "Init new repo");
    let status = ctx
        .git()
        .args(["init", "--shared=0600", "--bare"])
        .arg(&ctx.repo)
        .args(args)
        .status()?;
    if !status.success() {
        return Ok(code(status));
    }
    configure_repo(ctx, &ctx.repo)
}

pub(crate) fn clone(
    ctx: &Context,
    args: &[OsString],
    force: bool,
) -> io::Result<(i32, bool, Bootstrap)> {
    let mut bootstrap = Bootstrap::Ask;
    let mut checkout = true;
    let mut submodules = Vec::new();
    let mut git_args = Vec::new();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_bytes() {
            b"--bootstrap" => bootstrap = Bootstrap::Run,
            b"--no-bootstrap" => bootstrap = Bootstrap::Skip,
            b"--checkout" => checkout = true,
            b"-n" | b"--no-checkout" => checkout = false,
            b"--recursive" | b"--recurse-submodules" => submodules.push(OsString::from(":/")),
            b"--bare" | b"--mirror" => {}
            b"--separate-git-dir" => {
                args.next();
            }
            arg if arg.starts_with(b"--separate-git-dir=") => {}
            arg if arg.starts_with(b"--recurse-submodules=") => {
                let mut pathspec = OsString::from(":/");
                pathspec.push(OsStr::from_bytes(&arg[b"--recurse-submodules=".len()..]));
                submodules.push(pathspec);
            }
            _ => git_args.push(arg),
        }
    }

    display_private_perms(ctx, "initial");
    clone_replaces_repo(ctx, force)?;
    create_parent(&ctx.repo)?;

    let parent = ctx.repo.parent().unwrap_or(&ctx.cwd);
    let temp = TempDir::new(parent)?;
    let staged = temp.path.join("new-repo.git");
    debug(ctx, "Doing an initial clone of the repository");
    let status = ctx
        .git()
        .env("GIT_DIR", &staged)
        .current_dir(&temp.path)
        .args([
            "-c",
            "core.sharedrepository=0600",
            "clone",
            "--no-checkout",
            "--separate-git-dir",
        ])
        .arg(&staged)
        .args(git_args)
        .arg("repo.git")
        .status()?;
    if !status.success() {
        return Err(io::Error::other("Unable to clone the repository"));
    }
    let configured = configure_repo(ctx, &staged)?;
    if configured != 0 {
        return Ok((configured, false, Bootstrap::Skip));
    }

    // --no-checkout leaves the index empty, even though HEAD has been cloned.
    let status = ctx
        .git()
        .env("GIT_DIR", &staged)
        .env("GIT_INDEX_FILE", staged.join("index"))
        .current_dir(&ctx.work)
        .args(["reset", "--quiet", "--", ":/"])
        .status()?;
    if !status.success() {
        return Ok((code(status), false, Bootstrap::Skip));
    }
    publish_clone(ctx, force, parent, &staged)?;
    drop(temp);
    create_tracked_private_dirs(ctx)?;
    if !checkout {
        return Ok((0, false, bootstrap));
    }

    display_private_perms(ctx, "pre-checkout");
    let result = checkout_missing(ctx)?;
    if result != 0 {
        return Ok((result, true, Bootstrap::Skip));
    }

    let result = if submodules.is_empty() {
        0
    } else {
        code(
            ctx.git()
                .current_dir(&ctx.work)
                .args(["submodule", "update", "--init", "--recursive", "--"])
                .args(submodules)
                .status()?,
        )
    };
    let modified = ctx
        .git()
        .current_dir(&ctx.work)
        .args(["ls-files", "--modified", "-z"])
        .stderr(Stdio::inherit())
        .output()?;
    if !modified.stdout.is_empty() {
        println!(
            "**NOTE**\n  Local files with content that differs from the ones just\n  cloned were found in {}. They have been left\n  unmodified.\n\n  Please review and resolve any differences appropriately.\n  If you know what you're doing, and want to overwrite the\n  tracked files, consider 'eave checkout \"{}\"'.",
            ctx.work.display(),
            ctx.work.display()
        );
    }
    display_private_perms(ctx, "post-checkout");
    let result = if result == 0 {
        code(modified.status)
    } else {
        result
    };
    Ok((
        result,
        true,
        if result == 0 {
            bootstrap
        } else {
            Bootstrap::Skip
        },
    ))
}

fn clone_replaces_repo(ctx: &Context, force: bool) -> io::Result<bool> {
    if ctx.repo.is_dir() {
        if force {
            return Ok(true);
        }
        return Err(io::Error::other(format!(
            "Git repo already exists. [{}]\nUse '-f' if you want to force it to be overwritten.",
            ctx.repo.display()
        )));
    }
    if present(&ctx.repo)? {
        return Err(io::Error::other(format!(
            "Unable to clone the repository: '{}' already exists",
            ctx.repo.display()
        )));
    }
    Ok(false)
}

fn publish_clone(ctx: &Context, force: bool, parent: &Path, staged: &Path) -> io::Result<()> {
    if !clone_replaces_repo(ctx, force)? {
        return fs::rename(staged, &ctx.repo);
    }

    let mut backup = TempDir::new(parent)?;
    let previous = backup.path.join("previous-repo.git");
    fs::rename(&ctx.repo, &previous)?;
    if let Err(publish_err) = fs::rename(staged, &ctx.repo) {
        return match fs::rename(&previous, &ctx.repo) {
            Ok(()) => Err(publish_err),
            Err(restore_err) => {
                backup.preserve = true;
                Err(io::Error::other(format!(
                    "Unable to publish the cloned repository: {publish_err}; \
                     unable to restore the original repository: {restore_err}. \
                     Original repository preserved at '{}'.",
                    previous.display()
                )))
            }
        };
    }

    // Only remove old submodule worktrees once the replacement is installed.
    let cleanup = ctx
        .git()
        .env("GIT_DIR", &previous)
        .env("GIT_WORK_TREE", &ctx.work)
        .env("GIT_INDEX_FILE", previous.join("index"))
        .current_dir(&ctx.work)
        .args(["submodule", "deinit", "-f", "--all"])
        .status();
    match cleanup {
        Ok(status) if status.success() => {}
        result => {
            backup.preserve = true;
            let failure = match result {
                Ok(status) => status.to_string(),
                Err(error) => error.to_string(),
            };
            return Err(io::Error::other(format!(
                "Replacement repository installed, but old submodule cleanup failed: {failure}. \
                 Original repository preserved at '{}'.",
                previous.display()
            )));
        }
    }
    Ok(())
}

fn prepare_init_repo(ctx: &Context, force: bool) -> io::Result<()> {
    if ctx.repo.is_dir() {
        if !force {
            return Err(io::Error::other(format!(
                "Git repo already exists. [{}]\nUse '-f' if you want to force it to be overwritten.",
                ctx.repo.display()
            )));
        }
        debug(ctx, "Removing existing repo prior to init");
        ctx.git()
            .current_dir(&ctx.work)
            .args(["submodule", "deinit", "-f", "--all"])
            .status()?;
        fs::remove_dir_all(&ctx.repo)?;
    }
    Ok(())
}

fn configure_repo(ctx: &Context, repo: &Path) -> io::Result<i32> {
    debug(ctx, "Configuring new repo");
    for (key, value) in [
        ("core.bare", OsStr::new("false")),
        ("core.worktree", ctx.work.as_os_str()),
        ("status.showUntrackedFiles", OsStr::new("no")),
        ("yadm.managed", OsStr::new("true")),
    ] {
        let status = ctx
            .git()
            .env("GIT_DIR", repo)
            .args(["config", "--local", key])
            .arg(value)
            .status()?;
        if !status.success() {
            return Ok(code(status));
        }
    }
    Ok(0)
}

fn checkout_missing(ctx: &Context) -> io::Result<i32> {
    let deleted = ctx
        .git()
        .current_dir(&ctx.work)
        .args(["ls-files", "--deleted", "-z"])
        .stderr(Stdio::inherit())
        .output()?;
    if !deleted.status.success() {
        return Ok(code(deleted.status));
    }
    // Git reports directory/file conflicts as deleted paths. Exclude those and
    // paths behind symlinks before checkout-index, which must not follow them.
    let mut paths = deleted
        .stdout
        .split_inclusive(|&b| b == 0)
        .filter(|entry| {
            let path = OsStr::from_bytes(&entry[..entry.len() - 1]);
            can_checkout(&ctx.work, &ctx.work.join(path))
        })
        .peekable();
    if paths.peek().is_none() {
        return Ok(0);
    }
    let mut child = ctx
        .git()
        .current_dir(&ctx.work)
        .args(["checkout-index", "-u", "-z", "--stdin"])
        .stdin(Stdio::piped())
        .spawn()?;
    let written = (|| -> io::Result<()> {
        let mut input = BufWriter::new(child.stdin.take().expect("piped stdin"));
        for entry in paths {
            input.write_all(entry)?;
        }
        input.flush()
    })();
    let status = child.wait()?;
    if status.success() {
        written?;
    }
    Ok(code(status))
}

fn can_checkout(work: &Path, path: &Path) -> bool {
    if !fs::symlink_metadata(path).is_err_and(|err| err.kind() == io::ErrorKind::NotFound) {
        return false;
    }
    path.ancestors()
        .skip(1)
        .take_while(|parent| *parent != work)
        .all(|parent| match fs::symlink_metadata(parent) {
            Ok(metadata) => metadata.is_dir(),
            Err(err) => err.kind() == io::ErrorKind::NotFound,
        })
}

fn create_tracked_private_dirs(ctx: &Context) -> io::Result<()> {
    if ctx.work != ctx.home {
        return Ok(());
    }
    debug(ctx, "Determining if repo tracks private directories");
    for path in ctx.private_paths() {
        if !path.starts_with(&ctx.work) || !can_checkout(&ctx.work, &path) {
            continue;
        }
        let log = ctx
            .git()
            .current_dir(&ctx.work)
            .args(["--literal-pathspecs", "log", "-1", "--format=%H", "--"])
            .arg(&path)
            .output()?;
        if log.status.success() && !log.stdout.is_empty() {
            debug(ctx, format_args!("Creating {}", path.display()));
            DirBuilder::new().recursive(true).mode(0o700).create(path)?;
        }
    }
    Ok(())
}

fn display_private_perms(ctx: &Context, phase: &str) {
    if !ctx.debug {
        return;
    }
    for path in ctx.private_paths() {
        if let Ok(meta) = fs::metadata(&path)
            && meta.is_dir()
        {
            let mode = meta.permissions().mode();
            let perms: String = "rwxrwxrwx"
                .chars()
                .enumerate()
                .map(|(i, ch)| if mode & (0o400 >> i) == 0 { '-' } else { ch })
                .collect();
            debug(
                ctx,
                format_args!("{phase} private dir perms d{perms} {}", path.display()),
            );
        }
    }
}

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

fn debug(ctx: &Context, message: impl Display) {
    if ctx.debug {
        println!("DEBUG: {message}");
    }
}

fn create_parent(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(())
}

fn present(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

struct TempDir {
    path: PathBuf,
    preserve: bool,
}

impl TempDir {
    fn new(parent: &Path) -> io::Result<Self> {
        let pid = process::id();
        let mut serial = 0_u64;
        loop {
            let path = parent.join(format!("tmp.{pid}.{serial}"));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => {
                    return Ok(Self {
                        path,
                        preserve: false,
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => serial += 1,
                Err(err) => return Err(err),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if !self.preserve {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}
