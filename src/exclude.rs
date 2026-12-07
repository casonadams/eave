use crate::context::Context;
use std::ffi::OsString;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{fs, process};

#[derive(Clone, Copy)]
pub(crate) enum Part {
    Alternates,
    Encrypted,
}

impl Part {
    fn name(self) -> &'static str {
        match self {
            Self::Alternates => "alt",
            Self::Encrypted => "encrypt",
        }
    }
}

fn read_optional(path: &Path) -> io::Result<Vec<u8>> {
    match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        other => other,
    }
}

pub(crate) fn update(ctx: &Context, part: Part, entries: &[OsString]) -> io::Result<()> {
    let automatic = ctx.enabled("yadm.auto-exclude");
    if !automatic && matches!(part, Part::Alternates) {
        return Ok(());
    }
    let storage = storage_pattern(ctx)?;
    let info = ctx.repo.join("info");
    let fragment = |part: Part| info.join(format!("exclude.yadm-{}", part.name()));
    let part_path = fragment(part);
    if storage.is_none() && entries.is_empty() && !part_path.try_exists()? {
        return Ok(());
    }
    fs::create_dir_all(&info)?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(info.join("eave-excludes.lock"))?;
    lock.lock()?;
    let previous = read_optional(&part_path)?;
    let mut updated = Vec::new();
    if automatic {
        for entry in entries {
            updated.extend_from_slice(entry.as_encoded_bytes());
            updated.push(b'\n');
        }
    }
    let path = info.join("exclude");
    let old = read_optional(&path)?;
    let other = match part {
        Part::Alternates => Part::Encrypted,
        Part::Encrypted => Part::Alternates,
    };
    let other = read_optional(&fragment(other))?;
    let selected = if automatic { &updated } else { &previous };
    let (alternate, encrypted) = match part {
        Part::Alternates => (selected.as_slice(), other.as_slice()),
        Part::Encrypted => (other.as_slice(), selected.as_slice()),
    };
    let output = combine(&old, storage.as_deref(), alternate, encrypted);
    if old != output {
        replace(&path, &output)?;
    }
    if automatic && previous != updated {
        if updated.is_empty() {
            fs::remove_file(part_path)?;
        } else {
            replace(&part_path, &updated)?;
        }
    }
    Ok(())
}

fn storage_pattern(ctx: &Context) -> io::Result<Option<Vec<u8>>> {
    let repo = fs::canonicalize(&ctx.repo)?;
    let work = fs::canonicalize(&ctx.work)?;
    let Ok(relative) = repo.strip_prefix(work) else {
        return Ok(None);
    };
    let bytes = relative.as_os_str().as_encoded_bytes();
    if bytes.is_empty() || bytes.contains(&b'\n') {
        return Err(io::Error::other(
            "Cannot safely exclude the Git repository from the work tree",
        ));
    }
    let mut pattern = Vec::with_capacity(bytes.len() + 2);
    pattern.push(b'/');
    for &byte in bytes {
        if matches!(byte, b'\\' | b'*' | b'?' | b'[') {
            pattern.push(b'\\');
        }
        pattern.push(byte);
    }
    pattern.push(b'/');
    Ok(Some(pattern))
}

fn combine(old: &[u8], storage: Option<&[u8]>, alternate: &[u8], encrypted: &[u8]) -> Vec<u8> {
    let marker = b"# yadm-auto-excludes";
    let mut output = Vec::new();
    for line in old.split_inclusive(|&b| b == b'\n') {
        if line.strip_suffix(b"\n").unwrap_or(line) == marker {
            break;
        }
        output.extend_from_slice(line);
    }
    if !output.is_empty() && !output.ends_with(b"\n") {
        output.push(b'\n');
    }
    output.extend_from_slice(b"# yadm-auto-excludes\n# This section is managed by yadm.\n# Any edits below will be lost.\n");
    for (kind, content) in [(Part::Alternates, alternate), (Part::Encrypted, encrypted)] {
        if content.is_empty() {
            continue;
        }
        output.extend_from_slice(format!("# yadm {}\n", kind.name()).as_bytes());
        output.extend_from_slice(content);
        if !output.ends_with(b"\n") {
            output.push(b'\n');
        }
    }
    if let Some(storage) = storage {
        output.extend_from_slice(b"# eave Git repository\n");
        output.extend_from_slice(storage);
        output.push(b'\n');
    }
    output
}

fn replace(path: &Path, contents: &[u8]) -> io::Result<()> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    loop {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_file_name(format!(".eave-exclude-{}-{seq}", process::id()));
        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
        {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            result => result?,
        };
        let result = file.write_all(contents);
        drop(file);
        let result = result.and_then(|()| fs::rename(&temp, path));
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        return result;
    }
}
