use super::{Bootstrap, configure_repo, create_parent, debug, present};
use crate::context::{Context, code};
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder};
use std::io::{self, BufWriter, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{self, Stdio};

pub(crate) fn clone(
    ctx: &Context,
    args: &[OsString],
    force: bool,
) -> io::Result<(i32, bool, Bootstrap)> {
    let CloneOptions {
        bootstrap,
        checkout,
        submodules,
        git_args,
    } = CloneOptions::parse(args);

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

struct CloneOptions<'a> {
    bootstrap: Bootstrap,
    checkout: bool,
    submodules: Vec<OsString>,
    git_args: Vec<&'a OsString>,
}

impl<'a> CloneOptions<'a> {
    fn parse(args: &'a [OsString]) -> Self {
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
        Self {
            bootstrap,
            checkout,
            submodules,
            git_args,
        }
    }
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
