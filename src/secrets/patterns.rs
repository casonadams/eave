use super::metadata;
use crate::context::Context;
use crate::exclude::{self, Part};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};

#[derive(Default)]
pub(super) struct Patterns {
    includes: Vec<OsString>,
    excludes: Vec<OsString>,
}

impl Patterns {
    pub(super) fn parse(source: &[u8]) -> Self {
        let mut patterns = Self::default();
        for (excluded, raw) in rules(source) {
            let group = if excluded {
                &mut patterns.excludes
            } else {
                &mut patterns.includes
            };
            group.push(OsString::from_vec(raw.to_vec()));
        }
        patterns
    }

    pub(super) fn files(&self, ctx: &Context, untracked: bool) -> io::Result<Vec<OsString>> {
        if self.includes.is_empty() {
            return Ok(Vec::new());
        }
        let mut git = ctx.git();
        git.current_dir(&ctx.work)
            .args(["--glob-pathspecs", "ls-files", "-z"]);
        if untracked {
            git.arg("--others");
        }
        for pattern in &self.excludes {
            let mut arg = OsString::from("--exclude=/");
            arg.push(pattern);
            git.arg(arg);
        }
        let output = git.arg("--").args(&self.includes).output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "Unable to match encryption patterns: {}",
                String::from_utf8_lossy(&output.stderr).trim_end()
            )));
        }
        Ok(output
            .stdout
            .split(|&b| b == 0)
            .filter(|name| !name.is_empty())
            .map(|name| OsString::from_vec(name.strip_suffix(b"/").unwrap_or(name).to_vec()))
            .collect())
    }
}

fn rules(source: &[u8]) -> impl Iterator<Item = (bool, &[u8])> {
    source.split(|&b| b == b'\n').filter_map(|line| {
        if let Some(raw) = line.strip_prefix(b"!") {
            Some((true, raw))
        } else {
            match line.iter().find(|&&b| b != b' ' && b != b'\t') {
                None | Some(b'#') => None,
                _ => Some((false, line)),
            }
        }
    })
}

pub(super) fn read_patterns(ctx: &Context) -> io::Result<Option<Vec<u8>>> {
    if metadata(&ctx.encrypt)?.is_some_and(|m| m.is_file()) {
        match fs::read(&ctx.encrypt) {
            Ok(source) => Ok(Some(source)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    } else {
        Ok(None)
    }
}

pub(crate) fn selected(ctx: &Context) -> io::Result<&[OsString]> {
    if let Some(files) = ctx.encrypted.get() {
        return Ok(files);
    }
    let files = if ctx.repo.is_dir() {
        read_patterns(ctx)?
            .map_or_else(Patterns::default, |source| Patterns::parse(&source))
            .files(ctx, true)?
    } else {
        Vec::new()
    };
    Ok(ctx.encrypted.get_or_init(|| files))
}

pub(super) fn update_excludes(ctx: &Context, source: &[u8]) -> io::Result<()> {
    let entries = rules(source)
        .map(|(excluded, raw)| {
            let mut entry = OsString::from(if excluded { "!/" } else { "/" });
            entry.push(OsStr::from_bytes(raw));
            entry
        })
        .collect::<Vec<_>>();
    exclude::update(ctx, Part::Encrypted, &entries)
}

pub(crate) fn sync_excludes(ctx: &Context) -> io::Result<()> {
    if ctx.repo.is_dir() {
        let source = if ctx.enabled("yadm.auto-exclude") {
            read_patterns(ctx)?
        } else {
            None
        };
        update_excludes(ctx, source.as_deref().unwrap_or_default())?;
    }
    Ok(())
}
