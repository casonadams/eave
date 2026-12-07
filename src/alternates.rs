#[path = "alternate_template.rs"]
mod template;

use crate::context::{Context, code, executable};
use crate::{exclude, secrets};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use template::Processor;

pub(crate) fn run(ctx: &Context) -> io::Result<i32> {
    process(ctx, true)
}

pub(crate) fn run_auto(ctx: &Context) -> io::Result<i32> {
    process(ctx, false)
}

fn process(ctx: &Context, loud: bool) -> io::Result<i32> {
    ctx.require_repo()?;
    let tracked = ctx
        .git()
        .current_dir(&ctx.work)
        .args(["ls-files", "-z", "--", "*##*"])
        .stderr(Stdio::inherit())
        .output()?;
    if !tracked.status.success() {
        return Ok(code(tracked.status));
    }
    let encrypted = secrets::selected(ctx)?;

    let alt_dir = ctx.dir.join("alt");
    let mut targets: HashMap<PathBuf, Option<Choice>> = HashMap::new();
    let mut invalid = Vec::new();
    let mut local = None;
    let mut order = 0;
    for path in tracked
        .stdout
        .split(|&b| b == 0)
        .chain(encrypted.iter().map(|name| name.as_bytes()))
    {
        let Some(split) = path.windows(2).position(|part| part == b"##") else {
            continue;
        };
        let conditions = path[split + 2..]
            .split(|&byte| byte == b'/')
            .next()
            .unwrap();
        let source = ctx
            .work
            .join(OsStr::from_bytes(&path[..split + 2 + conditions.len()]));
        let base = ctx.work.join(OsStr::from_bytes(&path[..split]));
        let target = match base.strip_prefix(&alt_dir) {
            Ok(relative) => ctx.work.join(relative),
            Err(_) => base,
        };
        let slot = targets.entry(target).or_default();
        let local = local.get_or_insert_with(|| Local::read(ctx));
        match score(ctx, local, &source, conditions, loud) {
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

    let mut winners: Vec<_> = targets
        .iter()
        .filter_map(|(target, choice)| choice.as_ref().map(|choice| (target, choice)))
        .collect();
    // Other templates can invoke yadm and read the generated configuration.
    winners.sort_unstable_by_key(|(target, choice)| (*target != &ctx.config, choice.order));
    let copy = ctx.boolean("yadm.alt-copy") == Some(true);
    let mut ignores = Vec::with_capacity(winners.len());
    let mut linked = HashSet::new();
    for (target, choice) in winners {
        let parent = target.parent().unwrap();
        match fs::symlink_metadata(target) {
            Ok(metadata) if metadata.is_symlink() => fs::remove_file(target)?,
            Ok(metadata) if metadata.is_dir() => {
                println!(
                    "Skipping alt {} as {} is a directory",
                    choice.source.display(),
                    target.display()
                );
                continue;
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => fs::create_dir_all(parent)?,
            Err(err) => return Err(err),
        }
        let source = &choice.source;
        let result = if let Some(processor) = choice.processor {
            template::write(
                ctx,
                local.as_ref().unwrap(),
                processor,
                source,
                target,
                loud,
            )
        } else if copy {
            log(
                ctx,
                loud,
                format_args!("Copying {} to {}", source.display(), target.display()),
            );
            copy_file(source, target)
        } else {
            log(
                ctx,
                loud,
                format_args!("Linking {} to {}", source.display(), target.display()),
            );
            let relative = relative_path(parent, source);
            let result = remove_if_present(target).and_then(|()| symlink(&relative, target));
            linked.insert(relative);
            result
        };
        if let Err(err) = result {
            eprintln!(
                "Error: alternate '{}' -> '{}': {err}",
                source.display(),
                target.display()
            );
        }
        let mut entry = OsString::from("/");
        entry.push(target.strip_prefix(&ctx.work).unwrap());
        ignores.push(entry);
    }
    exclude::update(ctx, exclude::Part::Alternates, &ignores)?;
    for target in targets.keys() {
        match fs::read_link(target) {
            Ok(source) if !linked.contains(&source) => remove_if_present(target)?,
            Ok(_) => {}
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound
                        | io::ErrorKind::InvalidInput
                        | io::ErrorKind::NotADirectory
                ) => {}
            Err(err) => return Err(err),
        }
    }
    if !invalid.is_empty() {
        eprintln!(
            "\n**WARNING**\n  Invalid alternates have been detected.\n\n  See https://yadm.io/docs/alternates for supported alternate names.\n  Rename invalid alternates with `eave mv <old name> <new name>`.\n\n  Invalid alternates detected:"
        );
        for source in invalid {
            eprintln!("    * {}", source.display());
        }
        eprintln!("***********");
    }
    Ok(0)
}

struct Choice {
    source: PathBuf,
    points: usize,
    processor: Option<Processor>,
    order: usize,
}

enum Match {
    No,
    Invalid,
    Valid(usize, Option<Processor>),
}

fn score(ctx: &Context, local: &Local, source: &Path, conditions: &[u8], loud: bool) -> Match {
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
            b"t" | b"template" | b"yadm" if !negate && !source.is_dir() => {
                processor = Processor::choose(ctx, value);
                if processor.is_none() {
                    log(
                        ctx,
                        loud,
                        format_args!(
                            "No supported template processor for template {}",
                            source.display()
                        ),
                    );
                    return Match::No;
                }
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

#[derive(Default)]
struct Local {
    classes: Vec<OsString>,
    arch: OsString,
    os: OsString,
    hostname: OsString,
    user: OsString,
    distro: OsString,
    distro_family: OsString,
}

impl Local {
    fn read(ctx: &Context) -> Self {
        let mut local = Self::default();
        if let Ok(output) = ctx
            .git()
            .current_dir(&ctx.work)
            .args([
                "config",
                "--null",
                "--get-regexp",
                r"^local\.(class|arch|os|hostname|user|distro|distro-family)$",
            ])
            .output()
        {
            for entry in output.stdout.split(|&b| b == 0) {
                let (key, value) = split_at_byte(entry, b'\n');
                let slot = match key {
                    b"local.class" => {
                        local.classes.push(OsStr::from_bytes(value).to_owned());
                        continue;
                    }
                    b"local.arch" => &mut local.arch,
                    b"local.os" => &mut local.os,
                    b"local.hostname" => &mut local.hostname,
                    b"local.user" => &mut local.user,
                    b"local.distro" => &mut local.distro,
                    b"local.distro-family" => &mut local.distro_family,
                    _ => continue,
                };
                *slot = OsStr::from_bytes(value).to_owned();
            }
        }
        if local.classes.is_empty() {
            local.classes.push(OsString::new());
        }
        if local.arch.is_empty() {
            local.arch = command_value(ctx, "uname", &["-m"]);
        }
        if local.os.is_empty() {
            let wsl = fs::read("/proc/version").is_ok_and(|version| {
                version
                    .windows(9)
                    .any(|word| word == b"Microsoft" || word == b"microsoft")
            });
            local.os = if wsl {
                "WSL".into()
            } else {
                command_value(ctx, "uname", &["-s"])
            };
            if [b"CYGWIN".as_slice(), b"MINGW", b"MSYS"]
                .iter()
                .any(|prefix| local.os.as_bytes().starts_with(prefix))
            {
                local.os = command_value(ctx, "uname", &["-o"]);
            }
        }
        if local.hostname.is_empty() {
            let mut hostname = command_value(ctx, "uname", &["-n"]).into_vec();
            if let Some(dot) = hostname.iter().position(|&b| b == b'.') {
                hostname.truncate(dot);
            }
            local.hostname = OsString::from_vec(hostname);
        }
        if local.user.is_empty() {
            local.user = command_value(ctx, "id", &["-u", "-n"]);
        }
        if local.distro.is_empty() || local.distro_family.is_empty() {
            let release = fs::read("/etc/os-release").unwrap_or_default();
            let mut lines = release.split(|&b| b == b'\n');
            let id = lines
                .clone()
                .find_map(|line| line.strip_prefix(b"ID="))
                .unwrap_or(b"");
            let family = lines
                .find_map(|line| line.strip_prefix(b"ID_LIKE="))
                .unwrap_or(id);
            let unquote = |value: &[u8]| {
                OsString::from_vec(value.iter().copied().filter(|&b| b != b'"').collect())
            };
            if local.distro.is_empty() {
                local.distro = if available(ctx, "lsb_release") {
                    command_value(ctx, "lsb_release", &["-si"])
                } else {
                    unquote(id)
                };
            }
            if local.distro_family.is_empty() {
                local.distro_family = unquote(family);
            }
        }
        local
    }

    fn has_class(&self, value: &[u8]) -> bool {
        self.classes
            .iter()
            .any(|class| equal(class.as_bytes(), value))
    }

    fn class(&self) -> &[u8] {
        self.classes.last().map_or(b"", |class| class.as_bytes())
    }

    fn joined_classes(&self) -> OsString {
        self.classes.join(OsStr::new("\n"))
    }
}

fn available(ctx: &Context, program: &str) -> bool {
    env::var_os("PATH").is_some_and(|path| {
        env::split_paths(&path).any(|dir| executable(&ctx.work.join(dir).join(program)))
    })
}

fn command_value(ctx: &Context, program: &str, args: &[&str]) -> OsString {
    let Ok(mut output) = Command::new(program)
        .current_dir(&ctx.work)
        .args(args)
        .output()
    else {
        return OsString::new();
    };
    output
        .stdout
        .truncate(without_trailing_newlines(&output.stdout).len());
    OsString::from_vec(output.stdout)
}

fn equal(a: &[u8], b: &[u8]) -> bool {
    a.eq_ignore_ascii_case(b)
        || match (std::str::from_utf8(a), std::str::from_utf8(b)) {
            (Ok(a), Ok(b)) if !a.is_ascii() || !b.is_ascii() => a
                .chars()
                .flat_map(char::to_lowercase)
                .eq(b.chars().flat_map(char::to_lowercase)),
            _ => false,
        }
}

fn distro_equal(a: &[u8], b: &[u8]) -> bool {
    if equal(a, b) {
        return true;
    }
    let folded_bytes = |b: &u8| {
        if *b == b' ' {
            b'_'
        } else {
            b.to_ascii_lowercase()
        }
    };
    if a.iter().map(folded_bytes).eq(b.iter().map(folded_bytes)) {
        return true;
    }
    match (std::str::from_utf8(a), std::str::from_utf8(b)) {
        (Ok(a), Ok(b)) if !a.is_ascii() || !b.is_ascii() => {
            let space = |c| if c == ' ' { '_' } else { c };
            a.chars()
                .map(space)
                .flat_map(char::to_lowercase)
                .eq(b.chars().map(space).flat_map(char::to_lowercase))
        }
        _ => false,
    }
}

fn split_at_byte(input: &[u8], delim: u8) -> (&[u8], &[u8]) {
    input
        .iter()
        .position(|&b| b == delim)
        .map_or((input, b""), |i| (&input[..i], &input[i + 1..]))
}

fn without_trailing_newlines(value: &[u8]) -> &[u8] {
    let end = value.iter().rposition(|&b| b != b'\n').map_or(0, |i| i + 1);
    &value[..end]
}

fn relative_path(parent: &Path, source: &Path) -> PathBuf {
    let mut relative = PathBuf::new();
    for ancestor in parent.ancestors() {
        if let Ok(suffix) = source.strip_prefix(ancestor) {
            relative.push(suffix);
            break;
        }
        relative.push("..");
    }
    relative
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn copy_file(source: &Path, target: &Path) -> io::Result<()> {
    let mut input = File::open(source)?;
    let metadata = input.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "copy source is not a file",
        ));
    }
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create(true)
        .mode(metadata.mode() & 0o777);
    let mut output = match options.open(target) {
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied && target.exists() => {
            fs::remove_file(target)?;
            options.open(target)?
        }
        result => result?,
    };
    let dest = output.metadata()?;
    if (dest.dev(), dest.ino()) == (metadata.dev(), metadata.ino()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source and target are the same file",
        ));
    }
    output.set_len(0)?;
    io::copy(&mut input, &mut output)?;
    output.flush()
}

fn log(ctx: &Context, loud: bool, message: std::fmt::Arguments<'_>) {
    if loud {
        println!("{message}");
    } else if ctx.debug {
        println!("DEBUG: {message}");
    }
}
