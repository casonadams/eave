use crate::context::Context;
use std::ffi::OsString;
use std::path::Path;
use std::{fs, io};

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
    if !ctx.enabled("yadm.auto-exclude") {
        return Ok(());
    }
    let info = ctx.repo.join("info");
    let fragment = |part: Part| info.join(format!("exclude.yadm-{}", part.name()));
    let path = fragment(part);
    let mut updated = Vec::new();
    for entry in entries {
        updated.extend_from_slice(entry.as_encoded_bytes());
        updated.push(b'\n');
    }
    if read_optional(&path)? == updated {
        return Ok(());
    }
    if updated.is_empty() {
        fs::remove_file(&path)?;
    } else {
        fs::create_dir_all(&info)?;
        fs::write(&path, &updated)?;
    }
    let path = info.join("exclude");
    let old = read_optional(&path)?;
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
    for kind in [Part::Alternates, Part::Encrypted] {
        let content = read_optional(&fragment(kind))?;
        if content.is_empty() {
            continue;
        }
        output.extend_from_slice(format!("# yadm {}\n", kind.name()).as_bytes());
        output.extend_from_slice(&content);
        if !output.ends_with(b"\n") {
            output.push(b'\n');
        }
    }
    if old != output {
        fs::write(path, output)?;
    }
    Ok(())
}
