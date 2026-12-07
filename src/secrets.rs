use crate::context::Context;
use crate::exclude::{self, Part};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Default)]
struct Patterns {
    includes: Vec<OsString>,
    excludes: Vec<OsString>,
}

impl Patterns {
    fn parse(source: &[u8]) -> Self {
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

    fn files(&self, ctx: &Context, untracked: bool) -> io::Result<Vec<OsString>> {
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

fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn read_patterns(ctx: &Context) -> io::Result<Option<Vec<u8>>> {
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

fn update_excludes(ctx: &Context, source: &[u8]) -> io::Result<()> {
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

fn missing(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "{} does not exist. did you forget to create it?",
            path.display()
        ),
    )
}

pub(crate) fn encrypt(ctx: &Context) -> io::Result<i32> {
    let source = read_patterns(ctx)?.ok_or_else(|| missing(&ctx.encrypt))?;
    ctx.require_repo()?;
    update_excludes(ctx, &source)?;

    let patterns = Patterns::parse(&source);
    let files = patterns.files(ctx, true)?;
    let tracked = patterns.files(ctx, false)?;
    let files = ctx.encrypted.get_or_init(|| files);
    {
        let mut out = io::stdout().lock();
        print_files(&mut out, "Encrypting the following files:", files)?;
        if !tracked.is_empty() {
            print_files(
                &mut out,
                "Warning: The following files are tracked and will NOT be encrypted:",
                &tracked,
            )?;
        }
        out.flush()?;
    }
    let failed = || io::Error::other(format!("Unable to write {}", ctx.archive.display()));
    if files.is_empty() {
        return Err(io::Error::other(format!(
            "{}: no files matched the encryption patterns",
            failed()
        )));
    }

    let tmp = ArchiveTemp::create(&ctx.archive)?;
    let cipher = cipher(ctx, &tmp.0, false)?;
    let mut tar = Command::new("tar");
    tar.current_dir(&ctx.work)
        .args(["-cf", "-", "--"])
        .args(files);
    if !pipeline(tar, cipher)? {
        return Err(failed());
    }
    tmp.install(&ctx.archive)?;
    println!("Wrote new file: {}", ctx.archive.display());
    offer_to_add(ctx)?;
    Ok(0)
}

pub(crate) fn decrypt(ctx: &Context, list: bool) -> io::Result<i32> {
    if !metadata(&ctx.archive)?.is_some_and(|m| m.is_file()) {
        return Err(missing(&ctx.archive));
    }
    sync_excludes(ctx)?;
    let cipher = cipher(ctx, &ctx.archive, true)?;
    let mut tar = Command::new("tar");
    let failed = || io::Error::other("Unable to extract encrypted files.");
    if list {
        tar.current_dir(&ctx.work).args(["-tvf", "-"]);
        if !pipeline(cipher, tar)? {
            return Err(failed());
        }
    } else {
        // The outer directory stays private even if tar restores permissions on ".".
        let stage = ExtractTemp::create(&std::env::temp_dir())?;
        let payload = stage.0.join("payload");
        fs::create_dir(&payload)?;
        tar.current_dir(&payload)
            .env_remove("TAR_OPTIONS")
            .args(["--no-same-owner", "-xvf", "-"]);
        if !pipeline(cipher, tar)? {
            return Err(failed());
        }
        make_dir_accessible(&payload, fs::symlink_metadata(&payload)?.permissions())?;
        let work = fs::canonicalize(&ctx.work)?;
        let entries = InstallEntry::preflight(&payload, &work)?;
        InstallEntry::install_all(&entries, &payload, &work)?;
        println!("All files decrypted.");
    }
    Ok(0)
}

struct ExtractTemp(PathBuf);

impl ExtractTemp {
    fn create(parent: &Path) -> io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(".yadm-decrypt-{}-{id}", std::process::id()));
            match fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for ExtractTemp {
    fn drop(&mut self) {
        fn unlock_dirs(path: &Path) {
            let Ok(metadata) = fs::symlink_metadata(path) else {
                return;
            };
            if !metadata.is_dir() || make_dir_accessible(path, metadata.permissions()).is_err() {
                return;
            }
            if let Ok(entries) = fs::read_dir(path) {
                for entry in entries.flatten() {
                    unlock_dirs(&entry.path());
                }
            }
        }
        if fs::remove_dir_all(&self.0).is_err() {
            unlock_dirs(&self.0);
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn make_dir_accessible(path: &Path, permissions: fs::Permissions) -> io::Result<()> {
    let mode = permissions.mode();
    if mode & 0o700 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o700))?;
    }
    Ok(())
}

struct InstallEntry {
    name: OsString,
    directory: Option<(fs::Permissions, Vec<Self>)>,
}

impl InstallEntry {
    fn preflight(source: &Path, dest: &Path) -> io::Result<Vec<Self>> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let name = entry.file_name();
            let from = entry.path();
            let to = dest.join(&name);
            let kind = entry.file_type()?;
            if !(kind.is_dir() || kind.is_file() || kind.is_symlink()) {
                return Err(io::Error::other(format!(
                    "Unsupported encrypted archive entry: {}",
                    to.display()
                )));
            }
            Self::check_destination(&to, kind.is_dir())?;
            let directory = if kind.is_dir() {
                let permissions = entry.metadata()?.permissions();
                make_dir_accessible(&from, permissions.clone())?;
                Some((permissions, Self::preflight(&from, &to)?))
            } else {
                None
            };
            entries.push(Self { name, directory });
        }
        Ok(entries)
    }

    fn check_destination(path: &Path, directory: bool) -> io::Result<bool> {
        match fs::symlink_metadata(path) {
            Ok(m)
                if (directory && m.is_dir()) || (!directory && (m.is_file() || m.is_symlink())) =>
            {
                Ok(true)
            }
            Ok(_) => Err(io::Error::other(format!(
                "Encrypted archive entry conflicts with {}",
                path.display()
            ))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn install_all(entries: &[Self], source: &Path, dest: &Path) -> io::Result<()> {
        for entry in entries {
            let from = source.join(&entry.name);
            let to = dest.join(&entry.name);
            let exists = Self::check_destination(&to, entry.directory.is_some())?;
            if let Some((permissions, children)) = &entry.directory {
                if !exists {
                    fs::DirBuilder::new().mode(0o700).create(&to)?;
                }
                Self::install_all(children, &from, &to)?;
                if !exists {
                    fs::set_permissions(&to, permissions.clone())?;
                }
            } else if let Err(e) = fs::rename(&from, &to) {
                if e.kind() != io::ErrorKind::CrossesDevices {
                    return Err(e);
                }
                install_across_devices(&from, dest, &to)?;
            }
        }
        Ok(())
    }
}

fn install_across_devices(source: &Path, parent: &Path, dest: &Path) -> io::Result<()> {
    let temp = ExtractTemp::create(parent)?;
    let staged = temp.0.join("file");
    let metadata = fs::symlink_metadata(source)?;
    if metadata.is_symlink() {
        symlink(fs::read_link(source)?, &staged)?;
    } else {
        let permissions = metadata.permissions();
        let mut input = if permissions.mode() & 0o400 == 0 {
            fs::set_permissions(
                source,
                fs::Permissions::from_mode(permissions.mode() | 0o400),
            )?;
            let input = File::open(source);
            fs::set_permissions(source, permissions.clone())?;
            input?
        } else {
            File::open(source)?
        };
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&staged)?;
        io::copy(&mut input, &mut output)?;
        output.set_permissions(permissions)?;
    }
    fs::rename(staged, dest)
}

fn setting(ctx: &Context, key: &str, default: &str) -> OsString {
    ctx.setting(key)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.into())
}

fn cipher(ctx: &Context, archive: &Path, decrypt: bool) -> io::Result<Command> {
    let name = setting(ctx, "yadm.cipher", "gpg");
    match name.as_bytes() {
        b"gpg" => {
            let mut command = Command::new(setting(ctx, "yadm.gpg-program", "gpg"));
            if decrypt {
                command.arg("-d").arg(archive);
            } else {
                command.arg("--yes").current_dir(&ctx.work);
                let recipient = ctx.setting("yadm.gpg-recipient").unwrap_or_default();
                match recipient.as_bytes() {
                    b"" => {
                        command.arg("-c");
                    }
                    b"ASK" => {
                        command.args(["--no-default-recipient", "-e"]);
                    }
                    keys => {
                        command.arg("-e");
                        for key in keys
                            .split(|&b| matches!(b, b' ' | b'\t' | b'\n'))
                            .filter(|key| !key.is_empty())
                        {
                            command.arg("-r").arg(OsStr::from_bytes(key));
                        }
                    }
                }
                command.arg("--output").arg(archive);
            }
            Ok(command)
        }
        b"openssl" => {
            let mut command = Command::new(setting(ctx, "yadm.openssl-program", "openssl"));
            let mut option = OsString::from("-");
            option.push(setting(ctx, "yadm.openssl-ciphername", "aes-256-cbc"));
            command
                .args(["enc", if decrypt { "-d" } else { "-e" }])
                .arg(option)
                .arg("-salt");
            if ctx.boolean("yadm.openssl-old").unwrap_or(false) {
                command.args(["-md", "md5"]);
            } else {
                command.args(["-pbkdf2", "-iter", "100000", "-md", "sha512"]);
            }
            command
                .arg(if decrypt { "-in" } else { "-out" })
                .arg(archive);
            if !decrypt {
                command.current_dir(&ctx.work);
            }
            Ok(command)
        }
        _ => Err(io::Error::other(format!(
            "Unknown cipher '{}'",
            name.to_string_lossy()
        ))),
    }
}

fn spawn(command: &mut Command) -> io::Result<Child> {
    command.spawn().map_err(|e| {
        io::Error::new(
            e.kind(),
            format!(
                "Unable to run '{}': {e}",
                command.get_program().to_string_lossy()
            ),
        )
    })
}

fn pipeline(mut source: Command, mut sink: Command) -> io::Result<bool> {
    let mut producer = spawn(source.stdout(Stdio::piped()))?;
    sink.stdin(producer.stdout.take().expect("piped stdout"));
    let consumer = spawn(&mut sink);
    drop(sink);
    let mut consumer = match consumer {
        Ok(child) => child,
        Err(e) => {
            let _ = producer.kill();
            let _ = producer.wait();
            return Err(e);
        }
    };
    let received = consumer.wait();
    let sent = producer.wait();
    Ok(sent?.success() && received?.success())
}

struct ArchiveTemp(PathBuf);

impl ArchiveTemp {
    fn create(archive: &Path) -> io::Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = archive.with_file_name(format!(".yadm-archive-{}-{id}", std::process::id()));
            if path == archive {
                continue;
            }
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                Ok(_) => return Ok(Self(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    fn install(mut self, archive: &Path) -> io::Result<()> {
        if let Some(metadata) = metadata(archive)?.filter(|m| m.is_file()) {
            fs::set_permissions(&self.0, metadata.permissions())?;
        }
        fs::rename(&self.0, archive)?;
        self.0.clear();
        Ok(())
    }
}

impl Drop for ArchiveTemp {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

fn print_files(out: &mut impl Write, heading: &str, files: &[OsString]) -> io::Result<()> {
    writeln!(out, "{heading}")?;
    for file in files {
        out.write_all(file.as_bytes())?;
        out.write_all(b"\n")?;
    }
    out.write_all(b"\n")
}

fn offer_to_add(ctx: &Context) -> io::Result<()> {
    let mut git = ctx.git();
    let status = git
        .current_dir(&ctx.work)
        .args(["status", "--porcelain", "-uall", "--"])
        .arg(&ctx.archive)
        .output()?;
    if !status.status.success() || !status.stdout.starts_with(b"?? ") {
        return Ok(());
    }
    println!(
        "It appears that {} is not tracked by the dotfiles repository.",
        ctx.archive.display()
    );
    println!("Would you like to add it now? (y/n)");
    io::stdout().flush()?;
    if let Ok(tty) = File::open("/dev/tty") {
        let mut answer = Vec::new();
        BufReader::new(tty).read_until(b'\n', &mut answer)?;
        if matches!(answer.strip_suffix(b"\n").unwrap_or(&answer), b"y" | b"Y") {
            let status = ctx
                .git()
                .current_dir(&ctx.work)
                .args(["add", "--"])
                .arg(&ctx.archive)
                .status()?;
            if !status.success() {
                return Err(io::Error::other(format!(
                    "Unable to add {}",
                    ctx.archive.display()
                )));
            }
        }
    }
    Ok(())
}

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
