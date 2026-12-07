mod archive;
mod patterns;
mod permissions;

pub(crate) use archive::{decrypt, encrypt};
pub(crate) use patterns::{selected, sync_excludes};
pub(crate) use permissions::perms;

use std::fs;
use std::io;
use std::path::Path;

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
