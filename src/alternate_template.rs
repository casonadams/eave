use super::{Local, available, equal, log, without_trailing_newlines};
use crate::context::Context;
use std::borrow::Cow;
use std::cell::OnceCell;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy)]
pub(super) enum Processor {
    Default,
    J2,
    Envtpl,
    Esh,
}

impl Processor {
    pub(super) fn choose(ctx: &Context, value: &[u8]) -> Option<Self> {
        if value.is_empty() || value.eq_ignore_ascii_case(b"default") {
            Some(Self::Default)
        } else if value.eq_ignore_ascii_case(b"esh") && available(ctx, "esh") {
            Some(Self::Esh)
        } else if (value.eq_ignore_ascii_case(b"j2cli") || value.eq_ignore_ascii_case(b"j2"))
            && available(ctx, "j2")
        {
            Some(Self::J2)
        } else if (value.eq_ignore_ascii_case(b"envtpl") || value.eq_ignore_ascii_case(b"j2"))
            && available(ctx, "envtpl")
        {
            Some(Self::Envtpl)
        } else {
            None
        }
    }
}

pub(super) fn write(
    ctx: &Context,
    local: &Local,
    processor: Processor,
    source: &Path,
    target: &Path,
    loud: bool,
) -> io::Result<()> {
    let result = match processor {
        Processor::Default => render_default(ctx, local, source),
        _ => render_external(ctx, local, processor, source),
    };
    let mut output = match result {
        Ok(output) => output,
        Err(err) => {
            eprintln!(
                "{err}\nError: failed to process template '{}'",
                source.display()
            );
            return Ok(());
        }
    };
    output.truncate(without_trailing_newlines(&output).len());
    if target.is_file()
        && fs::read(target).is_ok_and(|old| without_trailing_newlines(&old) == output)
    {
        log(
            ctx,
            false,
            format_args!("Template output '{}' is unchanged", target.display()),
        );
        return Ok(());
    }
    output.push(b'\n');
    log(
        ctx,
        loud,
        format_args!(
            "Creating {} from template {}",
            target.display(),
            source.display()
        ),
    );
    let mode = fs::symlink_metadata(source)?.permissions();
    let (temp, mut file) = temporary_file(target.parent().unwrap())?;
    let result = file
        .write_all(&output)
        .and_then(|()| file.set_permissions(mode))
        .and_then(|()| fs::rename(&temp, target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn temporary_file(parent: &Path) -> io::Result<(PathBuf, File)> {
    static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
    loop {
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".yadm-template-{}-{sequence}", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
}

fn render_external(
    ctx: &Context,
    local: &Local,
    processor: Processor,
    source: &Path,
) -> io::Result<Vec<u8>> {
    let mut command = match processor {
        Processor::J2 => Command::new("j2"),
        Processor::Envtpl => {
            let mut command = Command::new("envtpl");
            command.args(["-o", "-", "--keep-template"]);
            command
        }
        Processor::Esh => Command::new("esh"),
        Processor::Default => unreachable!(),
    };
    command
        .arg(source)
        .current_dir(&ctx.work)
        .stderr(Stdio::inherit())
        .env("PWD", &ctx.work)
        .env("GIT_DIR", &ctx.repo)
        .env("YADM_CLASSES", local.joined_classes());
    let assignments = [
        ("YADM_CLASS", OsStr::from_bytes(local.class())),
        ("YADM_ARCH", &local.arch),
        ("YADM_OS", &local.os),
        ("YADM_HOSTNAME", &local.hostname),
        ("YADM_USER", &local.user),
        ("YADM_DISTRO", &local.distro),
        ("YADM_DISTRO_FAMILY", &local.distro_family),
        ("YADM_SOURCE", source.as_os_str()),
    ];
    for (key, value) in assignments {
        if matches!(processor, Processor::Esh) {
            let mut assignment = OsString::from(key);
            assignment.push("=");
            assignment.push(value);
            command.arg(assignment);
        } else {
            command.env(key, value);
        }
    }
    let result = command.output()?;
    if result.status.success() {
        Ok(result.stdout)
    } else {
        Err(io::Error::other(format!(
            "{} exited with {}",
            command.get_program().to_string_lossy(),
            result.status
        )))
    }
}

struct Frame {
    filename: PathBuf,
    input: BufReader<File>,
    identity: (u64, u64),
    line: usize,
}

impl Frame {
    fn new(filename: PathBuf, input: File) -> io::Result<Self> {
        let metadata = input.metadata()?;
        let identity = (metadata.dev(), metadata.ino());
        Ok(Self {
            filename,
            input: BufReader::new(input),
            identity,
            line: 0,
        })
    }

    fn error(&self, message: impl std::fmt::Display) -> io::Error {
        io::Error::other(format!(
            "{}:{}: error: {message}",
            self.filename.display(),
            self.line
        ))
    }
}

struct Branch {
    active: bool,
    has_else: bool,
}

fn render_default(ctx: &Context, local: &Local, source: &Path) -> io::Result<Vec<u8>> {
    let input = File::open(source).map_err(|err| {
        io::Error::other(format!(
            "{}:0: error: could not read input file: {err}",
            source.display()
        ))
    })?;
    let root = Frame::new(source.to_path_buf(), input)?;
    let values = Values {
        ctx,
        local,
        source,
        classes: OnceCell::new(),
    };
    let mut files = vec![root];
    let mut branches: Vec<Branch> = Vec::new();
    let mut line = Vec::new();
    let mut output = Vec::new();
    while let Some(file) = files.last_mut() {
        line.clear();
        let count = file
            .input
            .read_until(b'\n', &mut line)
            .map_err(|err| file.error(err))?;
        if count == 0 {
            if files.len() == 1 && !branches.is_empty() {
                return Err(files[0].error("unterminated if"));
            }
            files.pop();
            continue;
        }
        file.line += 1;
        let text = line.strip_suffix(b"\n").unwrap_or(&line);
        let active = branches.last().is_none_or(|branch| branch.active);
        match statement(text) {
            Some(b"else") => {
                let Some(branch) = branches.pop().filter(|branch| !branch.has_else) else {
                    return Err(file.error("else without matching if"));
                };
                let parent_active = branches.last().is_none_or(|branch| branch.active);
                branches.push(Branch {
                    active: parent_active && !branch.active,
                    has_else: true,
                });
                continue;
            }
            Some(b"endif") => {
                if branches.pop().is_none() {
                    return Err(file.error("endif without matching if"));
                }
                continue;
            }
            Some(tag) => {
                if let Some((lhs, negate, rhs)) = condition(tag) {
                    let active = active && {
                        let rhs = values.expand(rhs, &file.filename);
                        let matches = if lhs == b"yadm.class" {
                            local.has_class(&rhs)
                        } else {
                            equal(&values.get(lhs, &file.filename), &rhs)
                        };
                        matches != negate
                    };
                    branches.push(Branch {
                        active,
                        has_else: false,
                    });
                    continue;
                }
            }
            None => {}
        }
        if !active {
            continue;
        }
        let rendered = values.expand(text, &file.filename);
        if let Some(include) = statement(&rendered).and_then(include) {
            let include = source.parent().unwrap().join(OsStr::from_bytes(include));
            let input = File::open(&include).map_err(|err| {
                file.error(format_args!(
                    "could not read include file '{}': {err}",
                    include.display()
                ))
            })?;
            let included = Frame::new(include, input)?;
            if files
                .iter()
                .any(|parent| parent.identity == included.identity)
            {
                return Err(io::Error::other(format!(
                    "recursive template include '{}'",
                    included.filename.display()
                )));
            }
            files.push(included);
        } else {
            output.extend_from_slice(&rendered);
            output.push(b'\n');
        }
    }
    Ok(output)
}

struct Values<'a> {
    ctx: &'a Context,
    local: &'a Local,
    source: &'a Path,
    classes: OnceCell<OsString>,
}

impl Values<'_> {
    fn get<'a>(&'a self, name: &[u8], filename: &'a Path) -> Cow<'a, [u8]> {
        let value = match name {
            b"yadm.arch" => self.local.arch.as_bytes(),
            b"yadm.class" => self.local.class(),
            b"yadm.classes" => self
                .classes
                .get_or_init(|| self.local.joined_classes())
                .as_bytes(),
            b"yadm.distro" => self.local.distro.as_bytes(),
            b"yadm.distro_family" => self.local.distro_family.as_bytes(),
            b"yadm.filename" => filename.as_os_str().as_bytes(),
            b"yadm.hostname" => self.local.hostname.as_bytes(),
            b"yadm.os" => self.local.os.as_bytes(),
            b"yadm.source" => self.source.as_os_str().as_bytes(),
            b"yadm.user" => self.local.user.as_bytes(),
            b"env.PWD" => self.ctx.work.as_os_str().as_bytes(),
            b"env.GIT_DIR" => self.ctx.repo.as_os_str().as_bytes(),
            name => {
                return name
                    .strip_prefix(b"env.")
                    .and_then(|key| env::var_os(OsStr::from_bytes(key)))
                    .map_or(Cow::Borrowed(b""), |value| {
                        Cow::Owned(value.into_encoded_bytes())
                    });
            }
        };
        Cow::Borrowed(value)
    }

    fn expand<'a>(&self, text: &'a [u8], filename: &Path) -> Cow<'a, [u8]> {
        let mut output = None;
        let mut start = 0;
        let mut search = 0;
        while let Some(index) = text[search..].windows(2).position(|pair| pair == b"{{") {
            let i = search + index;
            search = i + 1;
            let expr = trim_start(&text[i + 2..]);
            if let Some((name, rest)) = variable(expr)
                && let Some(tail) = trim_start(rest).strip_prefix(b"}}")
            {
                let buffer = output.get_or_insert_with(|| Vec::with_capacity(text.len()));
                buffer.extend_from_slice(&text[start..i]);
                buffer.extend_from_slice(&self.get(name, filename));
                start = text.len() - tail.len();
                search = start;
            }
        }
        match output {
            Some(mut output) => {
                output.extend_from_slice(&text[start..]);
                Cow::Owned(output)
            }
            None => Cow::Borrowed(text),
        }
    }
}

fn blank(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

fn trim_start(input: &[u8]) -> &[u8] {
    let start = input.iter().position(|&b| !blank(b)).unwrap_or(input.len());
    &input[start..]
}

fn trim(input: &[u8]) -> &[u8] {
    let input = trim_start(input);
    let end = input.iter().rposition(|&b| !blank(b)).map_or(0, |i| i + 1);
    &input[..end]
}

fn statement(input: &[u8]) -> Option<&[u8]> {
    trim_start(input)
        .strip_prefix(b"{%")?
        .strip_suffix(b"%}")
        .map(trim)
}

fn variable(input: &[u8]) -> Option<(&[u8], &[u8])> {
    let key = input
        .strip_prefix(b"env.")
        .or_else(|| input.strip_prefix(b"yadm."))?;
    let end = key
        .iter()
        .position(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
        .unwrap_or(key.len());
    (end != 0).then(|| input.split_at(input.len() - key.len() + end))
}

fn after_word<'a>(input: &'a [u8], command: &[u8]) -> Option<&'a [u8]> {
    let rest = input.strip_prefix(command)?;
    rest.first()
        .copied()
        .filter(|&b| blank(b))
        .map(|_| trim_start(rest))
}

fn condition(input: &[u8]) -> Option<(&[u8], bool, &[u8])> {
    let (name, expr) = variable(after_word(input, b"if")?)?;
    let expr = trim_start(expr);
    let (negate, expr) = if let Some(rest) = expr.strip_prefix(b"==") {
        (false, rest)
    } else {
        (true, expr.strip_prefix(b"!=")?)
    };
    let value = trim_start(expr).strip_prefix(b"\"")?.strip_suffix(b"\"")?;
    Some((name, negate, value))
}

fn include(input: &[u8]) -> Option<&[u8]> {
    let path = after_word(input, b"include")?;
    let path = if let Some(path) = path.strip_prefix(b"\"") {
        path.strip_suffix(b"\"")?
    } else {
        path
    };
    (!path.is_empty() && !path.contains(&b'"')).then_some(path)
}
