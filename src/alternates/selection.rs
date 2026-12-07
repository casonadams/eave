use super::{Local, Processor, distro_equal, equal, split_at_byte};
use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub(super) struct Choice {
    pub(super) source: PathBuf,
    points: usize,
    pub(super) processor: Option<Processor>,
    pub(super) order: usize,
}

pub(super) struct Selection {
    pub(super) targets: HashMap<PathBuf, Option<Choice>>,
    pub(super) invalid: Vec<PathBuf>,
}

pub(super) enum Template {
    Directory,
    Unsupported,
    Processor(Processor),
}

enum Match {
    No,
    Invalid,
    Valid(usize, Option<Processor>),
}

pub(super) fn select<'path, 'local>(
    paths: impl Iterator<Item = &'path [u8]>,
    work: &Path,
    alt_dir: &Path,
    local: impl Fn() -> &'local Local,
    mut template: impl FnMut(&Path, &[u8]) -> Template,
) -> Selection {
    let mut targets: HashMap<PathBuf, Option<Choice>> = HashMap::new();
    let mut invalid = Vec::new();
    let mut order = 0;
    for path in paths {
        let Some(split) = path.windows(2).position(|part| part == b"##") else {
            continue;
        };
        let conditions = path[split + 2..]
            .split(|&byte| byte == b'/')
            .next()
            .unwrap();
        let source = work.join(OsStr::from_bytes(&path[..split + 2 + conditions.len()]));
        let base = work.join(OsStr::from_bytes(&path[..split]));
        let target = match base.strip_prefix(alt_dir) {
            Ok(relative) => work.join(relative),
            Err(_) => base,
        };
        let slot = targets.entry(target).or_default();
        match score(local(), &source, conditions, &mut template) {
            Match::Valid(points, processor) => {
                if let Some(old) = slot {
                    let better = match (processor, old.processor) {
                        (Some(_), None) => true,
                        (None, Some(_)) => false,
                        (Some(_), Some(_)) => points >= old.points,
                        (None, None) => points > old.points,
                    };
                    if better {
                        *old = Choice {
                            source,
                            points,
                            processor,
                            order: old.order,
                        };
                    }
                } else {
                    *slot = Some(Choice {
                        source,
                        points,
                        processor,
                        order,
                    });
                    order += 1;
                }
            }
            Match::Invalid => invalid.push(source),
            Match::No => {}
        }
    }
    Selection { targets, invalid }
}

fn score(
    local: &Local,
    source: &Path,
    conditions: &[u8],
    template: &mut impl FnMut(&Path, &[u8]) -> Template,
) -> Match {
    if conditions.is_empty() {
        return Match::No;
    }
    let mut points = 0;
    let mut processor = None;
    for field in conditions
        .strip_suffix(b",")
        .unwrap_or(conditions)
        .split(|&b| b == b',')
    {
        let (label, value) = split_at_byte(field, b'.');
        let (negate, label) = label
            .strip_prefix(b"~")
            .map_or((false, label), |label| (true, label));
        let label = if label.iter().any(u8::is_ascii_uppercase) {
            Cow::Owned(label.to_ascii_lowercase())
        } else {
            Cow::Borrowed(label)
        };
        let (matches, weight) = match label.as_ref() {
            b"default" if !negate => (true, 0),
            b"a" | b"arch" => (equal(value, local.arch.as_bytes()), 1),
            b"o" | b"os" => (equal(value, local.os.as_bytes()), 2),
            b"d" | b"distro" => (distro_equal(value, local.distro.as_bytes()), 4),
            b"f" | b"distro_family" => (distro_equal(value, local.distro_family.as_bytes()), 8),
            b"c" | b"class" => (local.has_class(value), 16),
            b"h" | b"hostname" => (equal(value, local.hostname.as_bytes()), 32),
            b"u" | b"user" => (equal(value, local.user.as_bytes()), 64),
            b"e" | b"extension" => continue,
            b"t" | b"template" | b"yadm" if !negate => {
                processor = match template(source, value) {
                    Template::Directory => return Match::Invalid,
                    Template::Unsupported => return Match::No,
                    Template::Processor(processor) => Some(processor),
                };
                (true, 0)
            }
            _ => return Match::Invalid,
        };
        if matches == negate {
            return Match::No;
        }
        points += weight + if negate { 0 } else { 1000 };
    }
    if points == 0 {
        Match::No
    } else {
        Match::Valid(points, processor)
    }
}
