use super::{metadata, selected};
use crate::context::Context;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

pub(crate) fn perms(ctx: &Context) -> io::Result<i32> {
    let files = selected(ctx)?;
    if let Some(metadata) = metadata(&ctx.archive)?.filter(|m| m.is_file()) {
        tighten(&ctx.archive, metadata.permissions())?;
    }
    if ctx.work == ctx.home {
        let [ssh, gpg] = ctx.private_paths();
        for (dir, setting) in [(ssh, "yadm.ssh-perms"), (gpg, "yadm.gpg-perms")] {
            if !ctx.enabled(setting) {
                continue;
            }
            let Some(metadata) = metadata(&dir)? else {
                continue;
            };
            if metadata.is_dir() {
                for entry in fs::read_dir(&dir)? {
                    let entry = entry?;
                    if !entry.file_name().as_bytes().starts_with(b"..") {
                        tighten_existing(&entry.path())?;
                    }
                }
            }
            tighten(&dir, metadata.permissions())?;
        }
    }
    for file in files {
        tighten_existing(&ctx.work.join(file))?;
    }
    Ok(0)
}

fn tighten_existing(path: &Path) -> io::Result<()> {
    if let Some(metadata) = metadata(path)? {
        tighten(path, metadata.permissions())?;
    }
    Ok(())
}

fn tighten(path: &Path, mut perms: fs::Permissions) -> io::Result<()> {
    let mode = perms.mode();
    if mode & 0o077 != 0 {
        perms.set_mode(mode & !0o077);
        fs::set_permissions(path, perms)?;
    }
    Ok(())
}
