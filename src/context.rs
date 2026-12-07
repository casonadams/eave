use std::cell::OnceCell;
use std::collections::HashMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

pub(crate) const SWITCHES: &[&str] = &[
    "--yadm-archive",
    "--yadm-bootstrap",
    "--yadm-config",
    "--yadm-data",
    "--yadm-dir",
    "--yadm-encrypt",
    "--yadm-repo",
    "-Y",
];

pub(crate) struct Context {
    pub(crate) home: PathBuf,
    pub(crate) cwd: PathBuf,
    pub(crate) dir: PathBuf,
    pub(crate) data: PathBuf,
    pub(crate) repo: PathBuf,
    pub(crate) config: PathBuf,
    pub(crate) encrypt: PathBuf,
    pub(crate) storage_overridden: bool,
    pub(crate) archive: PathBuf,
    pub(crate) bootstrap: PathBuf,
    pub(crate) work: PathBuf,
    pub(crate) debug: bool,
    pub(crate) encrypted: OnceCell<Vec<OsString>>,
    settings: HashMap<Vec<u8>, Option<OsString>>,
}

impl Context {
    pub(crate) fn parse() -> io::Result<(Self, Vec<OsString>)> {
        let home =
            env::home_dir().ok_or_else(|| io::Error::other("cannot determine home directory"))?;
        let cwd = env::current_dir()?;
        let mut overrides = HashMap::new();
        let mut args = env::args_os().skip(1);
        let mut command = Vec::new();
        while let Some(arg) = args.next() {
            if let Some(flag) = SWITCHES.iter().copied().find(|flag| arg == *flag) {
                let key = if flag == "-Y" { "dir" } else { &flag[7..] };
                let label = if key == "dir" { "yadm" } else { key };
                overrides.insert(key, qualify(&cwd, args.next(), label)?);
            } else {
                command.push(arg);
            }
        }
        let dir = overrides
            .remove("dir")
            .unwrap_or_else(|| xdg("XDG_CONFIG_HOME", home.join(".config")));
        let storage_overridden =
            overrides.contains_key("repo") || overrides.contains_key("archive");
        let data = overrides
            .remove("data")
            .unwrap_or_else(|| xdg("XDG_DATA_HOME", home.join(".local/share")));
        let mut path =
            |key, base: &Path, default| overrides.remove(key).unwrap_or_else(|| base.join(default));
        let ctx = Self {
            repo: path("repo", &data, "repo.git"),
            config: path("config", &dir, "config"),
            encrypt: path("encrypt", &dir, "encrypt"),
            bootstrap: path("bootstrap", &dir, "bootstrap"),
            archive: path("archive", &data, "archive"),
            work: home.clone(),
            home,
            cwd,
            dir,
            data,
            debug: false,
            storage_overridden,
            encrypted: OnceCell::new(),
            settings: HashMap::new(),
        };
        Ok((ctx, command))
    }

    pub(crate) fn load(&mut self, needs_work: bool) -> io::Result<()> {
        if self.config.try_exists()? {
            let result = Command::new("git")
                .args(["config", "--null", "--list", "--file"])
                .arg(&self.config)
                .env("GIT_DIR", &self.repo)
                .output()?;
            if !result.status.success() {
                return Err(io::Error::other(
                    String::from_utf8_lossy(&result.stderr).trim().to_owned(),
                ));
            }
            for record in result
                .stdout
                .split(|&byte| byte == 0)
                .filter(|record| !record.is_empty())
            {
                let mut parts = record.splitn(2, |&byte| byte == b'\n');
                if let Some(key) = parts.next() {
                    self.settings.insert(
                        key.to_vec(),
                        parts.next().map(|v| OsString::from_vec(v.to_vec())),
                    );
                }
            }
        }
        if needs_work && self.repo.is_dir() {
            let output = self
                .git()
                .args(["config", "--null", "--get", "core.worktree"])
                .stderr(Stdio::inherit())
                .output()?;
            if output.status.success() {
                let mut work = output.stdout;
                if work.last() == Some(&0) {
                    work.pop();
                }
                if !work.is_empty() {
                    self.work = self.repo.join(OsString::from_vec(work));
                }
            } else if output.status.code() != Some(1) {
                return Err(io::Error::other("cannot read yadm work tree"));
            }
        }
        fs::create_dir_all(&self.dir)?;
        fs::create_dir_all(&self.data)
    }

    pub(crate) fn git(&self) -> Command {
        let exe = self
            .settings
            .get(b"yadm.git-program".as_slice())
            .and_then(Option::as_deref)
            .filter(|s| !s.is_empty())
            .unwrap_or(OsStr::new("git"));
        let mut command = Command::new(exe);
        command.env("GIT_DIR", &self.repo);
        command
    }

    pub(crate) fn setting(&self, key: &str) -> Option<OsString> {
        self.settings.get(key.as_bytes()).cloned().flatten()
    }

    pub(crate) fn enabled(&self, key: &str) -> bool {
        self.boolean(key).unwrap_or(true)
    }

    pub(crate) fn boolean(&self, key: &str) -> Option<bool> {
        let Some(value) = self.settings.get(key.as_bytes())?.as_deref() else {
            return Some(true);
        };
        let value = value.as_encoded_bytes();
        if value.is_empty()
            || [b"false".as_slice(), b"no", b"off"]
                .iter()
                .any(|word| value.eq_ignore_ascii_case(word))
        {
            return Some(false);
        }
        if [b"true".as_slice(), b"yes", b"on"]
            .iter()
            .any(|word| value.eq_ignore_ascii_case(word))
        {
            return Some(true);
        }
        let number = match value.last().map(u8::to_ascii_lowercase) {
            Some(b'k' | b'm' | b'g') => &value[..value.len() - 1],
            _ => value,
        };
        str::from_utf8(number)
            .ok()?
            .parse::<i64>()
            .ok()
            .map(|n| n != 0)
    }

    pub(crate) fn require_repo(&self) -> io::Result<()> {
        if self.repo.is_dir() {
            Ok(())
        } else {
            Err(io::Error::other(
                "Git repo does not exist. did you forget to run 'init' or 'clone'?",
            ))
        }
    }

    pub(crate) fn private_paths(&self) -> [PathBuf; 2] {
        let gnupg = env::var_os("GNUPGHOME")
            .filter(|p| !p.is_empty())
            .map_or_else(|| self.work.join(".gnupg"), |p| self.cwd.join(p));
        [self.work.join(".ssh"), gnupg]
    }

    pub(crate) fn ensure_private_dirs(&self) -> io::Result<()> {
        if self.work == self.home && self.enabled("yadm.auto-private-dirs") {
            for dir in self.private_paths() {
                if !dir.is_dir() {
                    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
                }
            }
        }
        Ok(())
    }
}

fn xdg(key: &str, default: PathBuf) -> PathBuf {
    env::var_os(key)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or(default)
        .join("yadm")
}

pub(crate) fn qualify(cwd: &Path, arg: Option<OsString>, label: &str) -> io::Result<PathBuf> {
    let arg = arg
        .filter(|a| !a.is_empty())
        .ok_or_else(|| io::Error::other(format!("You can't specify an empty {label} path")))?;
    let path = Path::new(&arg);
    Ok(cwd.join(path.strip_prefix(".").unwrap_or(path)))
}

pub(crate) fn executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

pub(crate) fn code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|sig| 128 + sig))
        .unwrap_or(1)
}
