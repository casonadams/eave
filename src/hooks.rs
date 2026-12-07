use crate::context::{Context, code, executable};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const RELATIVE_PATH: &str = r#"() {
    local base=$1 target=$2 up=
    [[ $base == /* ]] || base=$PWD/$base
    [[ $target == /* ]] || target=$PWD/$target
    while [[ $base != "$target" && $target != "$base"/* && $base != / ]]; do
        base=${base%/*}
        base=${base:-/}
        up+=../
    done
    if [[ $target == "$base" ]]; then
        printf '%s\n' "${up%/}"
    elif [[ $base == / ]]; then
        printf '%s%s\n' "$up" "${target#/}"
    else
        printf '%s%s\n' "$up" "${target#"$base"/}"
    fi
}"#;
pub(crate) fn path(ctx: &Context, phase: &str, name: &OsStr) -> PathBuf {
    let mut filename = OsString::from(phase);
    filename.push("_");
    filename.push(name);
    ctx.dir.join("hooks").join(filename)
}

fn escaped(args: &[OsString]) -> OsString {
    let mut line = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            line.push(b' ');
        }
        for &byte in arg.as_encoded_bytes() {
            if matches!(byte, b' ' | b'\t' | b'\\') {
                line.push(b'\\');
            }
            line.push(byte);
        }
    }
    OsString::from_vec(line)
}

pub(crate) struct Hooks<'a> {
    pub(crate) name: &'a OsStr,
    pub(crate) args: &'a [OsString],
}

impl Hooks<'_> {
    pub(crate) fn run(&self, ctx: &Context, post: Option<i32>) -> io::Result<i32> {
        let hook = path(ctx, if post.is_some() { "post" } else { "pre" }, self.name);
        if !executable(&hook) {
            return Ok(0);
        }
        let exit = post.map(|status| status.to_string()).unwrap_or_default();
        let encrypted = ctx.encrypted.get().map_or_else(
            || OsString::from("unparsed"),
            |paths| paths.join(OsStr::new("\n")),
        );
        let result = code(
            Command::new(&hook)
                .env("GIT_DIR", &ctx.repo)
                .env("YADM_HOOK_COMMAND", self.name)
                .env("YADM_HOOK_DIR", &ctx.dir)
                .env("YADM_HOOK_DATA", &ctx.data)
                .env("YADM_HOOK_EXIT", exit)
                .env("YADM_HOOK_FULL_COMMAND", escaped(self.args))
                .env("YADM_HOOK_REPO", &ctx.repo)
                .env("YADM_HOOK_WORK", &ctx.work)
                .env("YADM_ENCRYPT_INCLUDE_FILES", encrypted)
                .env("BASH_FUNC_unix_path%%", "() { printf '%s\\n' \"$1\"; }")
                .env("BASH_FUNC_mixed_path%%", "() { printf '%s\\n' \"$1\"; }")
                .env("BASH_FUNC_builtin_dirname%%", "() { dirname -- \"$1\"; }")
                .env("BASH_FUNC_relative_path%%", RELATIVE_PATH)
                .status()?,
        );
        if post.is_none() && result != 0 {
            println!("Hook {} was not successful", hook.display());
            println!("{} will not be run", self.name.to_string_lossy());
        }
        Ok(result)
    }
}

pub(crate) fn bootstrap(ctx: &Context) -> io::Result<i32> {
    if !executable(&ctx.bootstrap) {
        return Err(io::Error::other(format!(
            "Cannot execute bootstrap\n'{}' is not an executable program.",
            ctx.bootstrap.display()
        )));
    }
    println!("Executing {}", ctx.bootstrap.display());
    io::stdout().flush()?;
    Err(Command::new(&ctx.bootstrap).env_remove("GIT_DIR").exec())
}

pub(crate) fn maybe_bootstrap(ctx: &Context, mode: crate::repository::Bootstrap) -> io::Result<()> {
    use crate::repository::Bootstrap;
    if matches!(mode, Bootstrap::Skip) || !executable(&ctx.bootstrap) {
        return Ok(());
    }
    if matches!(mode, Bootstrap::Ask) {
        println!(
            "Found {}\nIt appears that a bootstrap program exists.\nWould you like to execute it now? (y/n)",
            ctx.bootstrap.display()
        );
        let mut reply = String::new();
        let tty = match File::open("/dev/tty") {
            Ok(tty) => tty,
            Err(error) => {
                eprintln!("Cannot prompt for bootstrap: {error}");
                return Ok(());
            }
        };
        BufReader::new(tty).read_line(&mut reply)?;
        if !reply.trim_end_matches('\n').eq_ignore_ascii_case("y") {
            return Ok(());
        }
    }
    bootstrap(ctx).map(|_| ())
}

pub(crate) fn enter(ctx: &Context, args: &[OsString]) -> io::Result<i32> {
    let shell = env::var_os("SHELL")
        .filter(|p| executable(p.as_ref()))
        .ok_or_else(|| io::Error::other("$SHELL does not refer to an executable."))?;
    ctx.require_repo()?;
    crate::secrets::sync_excludes(ctx)?;
    let mut command = Command::new(&shell);
    let suffix = shell.as_encoded_bytes();
    let mut directory = "";
    if suffix.ends_with(b"bash") {
        command.arg("--norc");
        directory = "\\w";
    } else if suffix.ends_with(b"csh") || suffix.ends_with(b"zsh") {
        command.arg("-f");
        if suffix.ends_with(b"zsh") && env::var_os("TERM").as_deref() == Some(OsStr::new("dumb")) {
            command.arg("--no-zle");
        }
        directory = "%~";
    }
    let prompt = format!("eave shell ({}) {directory} > ", ctx.repo.display());
    command
        .env("GIT_DIR", &ctx.repo)
        .env("GIT_WORK_TREE", &ctx.work)
        .env("PROMPT", &prompt)
        .env("PS1", &prompt);
    let text = args.join(OsStr::new(" "));
    if text.is_empty() {
        println!("Entering eave repo");
        command.status()?;
        println!("Leaving eave repo");
        Ok(0)
    } else {
        Ok(code(command.arg("-c").arg(text).status()?))
    }
}
