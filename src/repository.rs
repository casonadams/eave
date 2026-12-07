mod clone;
mod legacy;

pub(crate) use clone::clone;
pub(crate) use legacy::{upgrade, warn_legacy};

use crate::context::{Context, code};
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::fs;
use std::io;
use std::path::Path;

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
