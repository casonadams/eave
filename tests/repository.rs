use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "yadm-lifecycle-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("could not create test home: {error}"),
            }
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_eave"));
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("LC_ALL", "C")
            .env("HOME", &self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "protocol.file.allow")
            .env("GIT_CONFIG_VALUE_0", "always")
            .current_dir(&self.0);
        command
    }

    fn yadm(&self, args: &[&str]) -> Vec<u8> {
        ok(self.command().args(args).output().unwrap())
    }

    fn repo(&self) -> PathBuf {
        self.0.join(".local/share/yadm/repo.git")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ok(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

#[test]
fn clone_skips_path_type_conflicts_and_checks_out_raw_filenames() {
    let source = Home::new();
    source.yadm(&["init", "-b", "dotfiles"]);
    let raw = OsStr::from_bytes(b"z\n\xfffile");
    fs::write(source.0.join(raw), b"raw checkout").unwrap();
    fs::write(source.0.join("a-file"), b"remote file").unwrap();
    fs::create_dir(source.0.join("b-dir")).unwrap();
    fs::write(source.0.join("b-dir/file"), b"remote directory entry").unwrap();
    ok(source
        .command()
        .args(["add", "a-file", "b-dir/file"])
        .arg(raw)
        .output()
        .unwrap());
    source.yadm(&["commit", "-m", "source files"]);

    let target = Home::new();
    fs::create_dir(target.0.join("a-file")).unwrap();
    fs::write(target.0.join("a-file/local"), b"local directory entry").unwrap();
    fs::create_dir(target.0.join("user-dir")).unwrap();
    symlink("user-dir", target.0.join("b-dir")).unwrap();
    let output = ok(target
        .command()
        .args(["clone", "--no-bootstrap"])
        .arg(source.repo())
        .output()
        .unwrap());
    assert!(String::from_utf8_lossy(&output).contains("Local files with content that differs"));
    assert_eq!(
        fs::read(target.0.join("a-file/local")).unwrap(),
        b"local directory entry"
    );
    assert_eq!(
        fs::read_link(target.0.join("b-dir")).unwrap(),
        PathBuf::from("user-dir")
    );
    assert!(!target.0.join("user-dir/file").exists());
    assert_eq!(fs::read(target.0.join(raw)).unwrap(), b"raw checkout");
}

#[test]
fn failed_forced_clone_preserves_local_commit_and_index() {
    let target = Home::new();
    target.yadm(&["init", "-b", "local"]);
    let file = target.0.join("local");
    fs::write(&file, b"committed\n").unwrap();
    target.yadm(&["add", "local"]);
    target.yadm(&["commit", "-m", "local commit"]);
    let head = target.yadm(&["rev-parse", "HEAD"]);

    fs::write(&file, b"staged\n").unwrap();
    target.yadm(&["add", "local"]);
    fs::write(&file, b"unstaged\n").unwrap();
    let output = target
        .command()
        .args(["clone", "-f", "--no-bootstrap"])
        .arg(target.0.join("missing-source"))
        .output()
        .unwrap();

    assert!(!output.status.success());
    assert_eq!(target.yadm(&["rev-parse", "HEAD"]), head);
    assert_eq!(target.yadm(&["show", "HEAD:local"]), b"committed\n");
    assert_eq!(target.yadm(&["show", ":local"]), b"staged\n");
    assert_eq!(fs::read(file).unwrap(), b"unstaged\n");
}

#[test]
fn forced_clone_replaces_overridden_repo_without_overwriting_worktree_conflicts() {
    let source = Home::new();
    source.yadm(&["init", "-b", "dotfiles"]);
    fs::write(source.0.join("local"), b"incoming\n").unwrap();
    fs::write(source.0.join("new"), b"new file\n").unwrap();
    source.yadm(&["add", "local", "new"]);
    source.yadm(&["commit", "-m", "incoming commit"]);

    let target = Home::new();
    let repo = target.0.join("custom/repo.git");
    let yadm = |args: &[&str]| {
        ok(target
            .command()
            .arg("--yadm-repo")
            .arg(&repo)
            .args(args)
            .output()
            .unwrap())
    };
    yadm(&["init", "-b", "local"]);
    fs::write(target.0.join("local"), b"original\n").unwrap();
    yadm(&["add", "local"]);
    yadm(&["commit", "-m", "old commit"]);

    let source_repo = source.repo();
    yadm(&[
        "clone",
        "-f",
        "--no-bootstrap",
        source_repo.to_str().unwrap(),
    ]);

    assert_eq!(
        yadm(&["rev-parse", "HEAD"]),
        source.yadm(&["rev-parse", "HEAD"])
    );
    assert_eq!(yadm(&["show", ":local"]), b"incoming\n");
    assert_eq!(fs::read(target.0.join("local")).unwrap(), b"original\n");
    assert_eq!(fs::read(target.0.join("new")).unwrap(), b"new file\n");
}

#[test]
fn upgrade_restores_earlier_submodules_on_refusal_and_stages_tracked_archive_on_success() {
    let module = Home::new();
    module.yadm(&["init", "-b", "dotfiles"]);
    fs::write(module.0.join("entry"), b"checked in").unwrap();
    module.yadm(&["add", "entry"]);
    module.yadm(&["commit", "-m", "module files"]);

    let home = Home::new();
    let legacy = ["--yadm-data", ".yadm"];
    ok(home
        .command()
        .args(legacy)
        .args(["init", "-b", "dotfiles"])
        .output()
        .unwrap());
    for path in ["a-module", "b [module]"] {
        ok(home
            .command()
            .args(legacy)
            .args(["submodule", "add"])
            .arg(module.repo())
            .arg(path)
            .output()
            .unwrap());
    }
    fs::write(home.0.join(".yadm/files.gpg"), b"archive to migrate").unwrap();
    ok(home
        .command()
        .args(legacy)
        .args(["add", ".yadm/files.gpg"])
        .output()
        .unwrap());
    ok(home
        .command()
        .args(legacy)
        .args(["commit", "-m", "legacy data"])
        .output()
        .unwrap());

    let first_entry = home.0.join("a-module/entry");
    let dirty_entry = home.0.join("b [module]/entry");
    fs::write(&dirty_entry, b"local edits").unwrap();
    let refused = home.command().arg("upgrade").output().unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("Could not deinit submodule b [module]")
    );
    assert!(home.0.join(".yadm/repo.git/HEAD").is_file());
    assert!(!home.repo().exists());
    assert_eq!(fs::read(&first_entry).unwrap(), b"checked in");
    assert_eq!(fs::read(&dirty_entry).unwrap(), b"local edits");

    home.yadm(&["upgrade", "-f"]);
    assert_eq!(fs::read(first_entry).unwrap(), b"checked in");
    assert_eq!(fs::read(dirty_entry).unwrap(), b"checked in");
    assert_eq!(
        fs::read(home.0.join(".local/share/yadm/archive")).unwrap(),
        b"archive to migrate"
    );
    assert_eq!(
        home.yadm(&["diff", "--cached", "--name-status", "-M"]),
        b"R100\t.yadm/files.gpg\t.local/share/yadm/archive\n"
    );
}
