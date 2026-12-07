mod alternates;
mod context;
mod exclude;
mod hooks;
mod repository;
mod secrets;

use context::{Context, SWITCHES, code, executable, qualify};
use hooks::Hooks;
use repository::Bootstrap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, Write};
use std::process;

const COMMANDS: &[&str] = &[
    "alt",
    "bootstrap",
    "clean",
    "clone",
    "config",
    "decrypt",
    "encrypt",
    "enter",
    "git-crypt",
    "gitconfig",
    "help",
    "init",
    "introspect",
    "list",
    "perms",
    "transcrypt",
    "upgrade",
    "version",
];
const CONFIGS: &[&str] = &[
    "local.arch",
    "local.class",
    "local.distro",
    "local.distro-family",
    "local.hostname",
    "local.os",
    "local.user",
    "yadm.alt-copy",
    "yadm.auto-alt",
    "yadm.auto-exclude",
    "yadm.auto-perms",
    "yadm.auto-private-dirs",
    "yadm.cipher",
    "yadm.git-program",
    "yadm.gpg-perms",
    "yadm.gpg-program",
    "yadm.gpg-recipient",
    "yadm.openssl-ciphername",
    "yadm.openssl-old",
    "yadm.openssl-program",
    "yadm.ssh-perms",
];

fn main() {
    process::exit(run().unwrap_or_else(report));
}

fn report(error: io::Error) -> i32 {
    eprintln!("ERROR: {error}");
    1
}

struct Invocation {
    arguments: Vec<OsString>,
    force: bool,
    all: bool,
    list: bool,
}

impl Invocation {
    fn parse(ctx: &mut Context, name: &OsStr, args: &[OsString]) -> io::Result<Self> {
        let mut invocation = Self {
            arguments: Vec::new(),
            force: false,
            all: false,
            list: false,
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("-a") => invocation.all = true,
                Some("-d") => ctx.debug = true,
                Some("-f") => invocation.force = true,
                Some("-w") => ctx.work = qualify(&ctx.cwd, args.next().cloned(), "work tree")?,
                Some("-l") => {
                    invocation.list = true;
                    if name == "clone" || name == "config" {
                        invocation.arguments.push(arg.clone());
                    }
                }
                _ => invocation.arguments.push(arg.clone()),
            }
        }
        if !ctx.work.is_dir() {
            return Err(io::Error::other(format!(
                "Work tree does not exist: [{}]",
                ctx.work.display()
            )));
        }
        Ok(invocation)
    }
}

fn run() -> io::Result<i32> {
    let (mut ctx, args) = Context::parse()?;
    let (command, rest) = args
        .split_first()
        .map_or((OsStr::new(""), &[][..]), |(cmd, rest)| {
            (cmd.as_os_str(), rest)
        });
    let asset = match (command.to_str(), rest) {
        (Some("completion"), [shell]) if shell == "zsh" => Some(include_str!("../eave.plugin.zsh")),
        (Some("man"), []) => Some(include_str!("../man/man1/eave.1")),
        (Some("completion"), _) => return Err(io::Error::other("Usage: eave completion zsh")),
        (Some("man"), _) => return Err(io::Error::other("Usage: eave man")),
        _ => None,
    };
    if let Some(asset) = asset {
        io::stdout().lock().write_all(asset.as_bytes())?;
        return Ok(0);
    }
    let name = match command.to_str() {
        Some("--help" | "") => OsStr::new("help"),
        Some("--version") => OsStr::new("version"),
        _ => command,
    };
    let hook_name = match command.to_str() {
        Some("") => command,
        Some("git-crypt") => OsStr::new("git_crypt"),
        _ => name,
    };
    let hooks = Hooks {
        name: hook_name,
        args: &args,
    };
    let needs_work = !matches!(name.to_str(), Some("help" | "version" | "introspect"))
        || ["pre", "post"]
            .iter()
            .any(|phase| executable(&hooks::path(&ctx, phase, hook_name)));
    ctx.load(needs_work)?;
    if !args.iter().any(|arg| {
        arg.as_encoded_bytes()
            .windows(7)
            .any(|word| word == b"upgrade")
    }) {
        repository::warn_legacy(&ctx);
    }
    let internal = name
        .to_str()
        .is_some_and(|s| COMMANDS.contains(&s) && s != "gitconfig");
    let parsed = if internal && !matches!(name.to_str(), Some("enter" | "git-crypt")) {
        Some(Invocation::parse(&mut ctx, name, rest)?)
    } else {
        None
    };
    let pre = if command.is_empty() {
        0
    } else {
        hooks.run(&ctx, None)?
    };
    if pre != 0 {
        return Ok(pre);
    }
    let mut state = Actions {
        changes: false,
        bootstrap: Bootstrap::Skip,
    };
    let result = dispatch(&ctx, name, parsed.as_ref(), rest, &mut state)
        .and_then(|status| state.apply(&ctx, status));
    let exit = result.unwrap_or_else(report);
    if let Err(error) = hooks.run(&ctx, Some(exit)) {
        report(error);
    }
    Ok(exit)
}

struct Actions {
    changes: bool,
    bootstrap: Bootstrap,
}

impl Actions {
    fn apply(self, ctx: &Context, mut status: i32) -> io::Result<i32> {
        if self.changes && ctx.repo.is_dir() {
            if ctx.enabled("yadm.auto-alt") {
                let alt = alternates::run_auto(ctx)?;
                if status == 0 {
                    status = alt;
                }
            }
            if ctx.enabled("yadm.auto-perms") {
                let perms = secrets::perms(ctx)?;
                if status == 0 {
                    status = perms;
                }
            }
        }
        hooks::maybe_bootstrap(ctx, self.bootstrap)?;
        Ok(status)
    }
}

fn dispatch(
    ctx: &Context,
    name: &OsStr,
    parsed: Option<&Invocation>,
    raw: &[OsString],
    state: &mut Actions,
) -> io::Result<i32> {
    match name.to_str() {
        Some("enter") => return hooks::enter(ctx, raw),
        Some("git-crypt") => return enter_extension(ctx, "git-crypt", raw),
        _ => {}
    }
    let Some(args) = parsed else {
        ctx.require_repo()?;
        secrets::sync_excludes(ctx)?;
        ctx.ensure_private_dirs()?;
        state.changes = true;
        let git_name = if name == "gitconfig" {
            OsStr::new("config")
        } else {
            name
        };
        return Ok(code(ctx.git().arg(git_name).args(raw).status()?));
    };
    match name.to_str() {
        Some("alt") => alternates::run(ctx),
        Some("bootstrap") => hooks::bootstrap(ctx),
        Some("clean") => Err(io::Error::other(
            "\"git clean\" has been disabled for safety. You could end up removing all unmanaged files.",
        )),
        Some("clone") => {
            let (exit, changes, bootstrap) = repository::clone(ctx, &args.arguments, args.force)?;
            state.changes = changes;
            state.bootstrap = bootstrap;
            Ok(exit)
        }
        Some("config") => config(ctx, &args.arguments, state),
        Some("decrypt") => {
            let exit = secrets::decrypt(ctx, args.list)?;
            state.changes = exit == 0;
            Ok(exit)
        }
        Some("encrypt") => {
            let exit = secrets::encrypt(ctx)?;
            state.changes = exit == 0;
            Ok(exit)
        }
        Some("help") => help(ctx),
        Some("init") => {
            let exit = repository::init(ctx, &args.arguments, args.force)?;
            state.changes = exit == 0;
            Ok(exit)
        }
        Some("introspect") => introspect(ctx, &args.arguments),
        Some("list") => {
            ctx.require_repo()?;
            let mut git = ctx.git();
            if args.all {
                git.current_dir(&ctx.work);
            }
            Ok(code(git.arg("ls-files").status()?))
        }
        Some("perms") => secrets::perms(ctx),
        Some("transcrypt") => enter_extension(ctx, "transcrypt", &args.arguments),
        Some("upgrade") => repository::upgrade(ctx, args.force),
        Some("version") => {
            println!("eave version {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        _ => unreachable!(),
    }
}

fn enter_extension(ctx: &Context, executable: &str, args: &[OsString]) -> io::Result<i32> {
    let mut command = Vec::with_capacity(args.len() + 1);
    command.push(OsString::from(executable));
    command.extend_from_slice(args);
    if !std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .any(|dir| context::executable(&dir.join(executable)))
    {
        return Err(io::Error::other(format!(
            "This functionality requires {executable} to be installed, but the command '{executable}' cannot be located."
        )));
    }
    hooks::enter(ctx, &command)
}

fn config(ctx: &Context, args: &[OsString], state: &mut Actions) -> io::Result<i32> {
    if args.is_empty() {
        println!("eave supports the following configurations:\n");
        for key in CONFIGS {
            println!("  {key}");
        }
        println!("\nSee the CONFIGURATION section of man yadm for details.");
        return Ok(0);
    }
    let mut git = ctx.git();
    git.arg("config");
    if args
        .iter()
        .any(|arg| CONFIGS[..7].iter().any(|key| arg == *key))
    {
        ctx.require_repo()?;
        state.changes = true;
    } else {
        if let Some(parent) = ctx.config.parent() {
            fs::create_dir_all(parent)?;
        }
        git.arg("--file").arg(&ctx.config);
    }
    Ok(code(git.args(args).status()?))
}

fn introspect(ctx: &Context, args: &[OsString]) -> io::Result<i32> {
    let items = match args.first().and_then(|arg| arg.to_str()) {
        Some("commands") => COMMANDS,
        Some("configs") => CONFIGS,
        Some("switches") => SWITCHES,
        Some("repo") => {
            let mut out = io::stdout().lock();
            out.write_all(ctx.repo.as_os_str().as_encoded_bytes())?;
            out.write_all(b"\n")?;
            return Ok(0);
        }
        _ => return Ok(0),
    };
    write!(io::stdout().lock(), "{}", items.join("\n"))?;
    Ok(0)
}

fn help(ctx: &Context) -> io::Result<i32> {
    println!("Usage: eave <command> [options...]\n");
    println!(
        "Manage dotfiles with Git. Unrecognized commands and aliases run in the managed repository."
    );
    println!("\nCommands:\n  {}", COMMANDS.join(", "));
    println!("\nInstall assets:\n  eave completion zsh\n  eave man");
    println!("\nPath overrides:\n  {}", SWITCHES.join(", "));
    println!(
        "\nConfig: {}\nRepository: {}\nArchive: {}",
        ctx.config.display(),
        ctx.repo.display(),
        ctx.archive.display()
    );
    println!("\nRun \"eave man | man -l -\" for the manual.");
    Ok(1)
}
