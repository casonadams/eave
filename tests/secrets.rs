use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

struct TestHome(PathBuf);

impl TestHome {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "yadm-secrets-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => {
                    fs::create_dir(path.join("home")).unwrap();
                    return Self(path);
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("cannot create test directory: {err}"),
            }
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        let home = self.0.join("home");
        Command::new(env!("CARGO_BIN_EXE_eave"))
            .current_dir(&home)
            .env("HOME", &home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GNUPGHOME")
            .env_remove("TAR_OPTIONS")
            .arg("--yadm-dir")
            .arg(self.0.join("config"))
            .arg("--yadm-data")
            .arg(self.0.join("data"))
            .args(args)
            .output()
            .unwrap()
    }

    fn ok(&self, args: &[&str]) {
        let output = self.run(args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn openssl_archive_preserves_raw_names_and_survives_failed_replacement() {
    let fixture = TestHome::new();
    fixture.ok(&["init"]);
    fixture.ok(&["config", "yadm.auto-perms", "false"]);
    fixture.ok(&["config", "yadm.cipher", "openssl"]);

    let wrapper = fixture.0.join("openssl-with-passphrase");
    fs::write(
        &wrapper,
        b"#!/bin/sh\nexec openssl \"$@\" -pass pass:archive-test\n",
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    fixture.ok(&["config", "yadm.openssl-program", wrapper.to_str().unwrap()]);

    let archive = fixture.0.join("data/archive");
    let home = fixture.0.join("home");
    let secret = home.join(OsStr::from_bytes(b"secret name\n\xff"));
    let public = home.join("secret public");
    let tracked = home.join("secret tracked");
    fs::write(
        fixture.0.join("config/encrypt"),
        b"secret*\n!secret public\n",
    )
    .unwrap();
    for (path, content) in [
        (&archive, &b"old archive"[..]),
        (&secret, b"secret\0contents"),
        (&public, b"not encrypted"),
        (&tracked, b"tracked content"),
    ] {
        fs::write(path, content).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o640)).unwrap();
    }
    fixture.ok(&["add", "-f", "--", "secret tracked"]);
    fixture.ok(&["encrypt"]);
    let working_archive = fs::read(&archive).unwrap();
    assert!(working_archive.starts_with(b"Salted__"));
    assert_eq!(mode(&archive), 0o640);

    for path in [&secret, &public, &tracked] {
        fs::remove_file(path).unwrap();
    }
    fixture.ok(&["decrypt", "-l"]);
    assert!(!secret.exists());
    fixture.ok(&["decrypt"]);
    assert_eq!(fs::read(&secret).unwrap(), b"secret\0contents");
    assert_eq!(mode(&secret), 0o640);
    assert!(!public.exists() && !tracked.exists());

    fixture.ok(&[
        "config",
        "yadm.openssl-ciphername",
        "invalid-cipher-for-test",
    ]);
    assert!(!fixture.run(&["encrypt"]).status.success());
    assert_eq!(fs::read(&archive).unwrap(), working_archive);
    fixture.ok(&["perms"]);
    assert_eq!(mode(&archive), 0o600);
    assert_eq!(mode(&secret), 0o600);
}

fn tar_cipher(fixture: &TestHome, source: &Path, exit: i32) {
    let archive = fixture.0.join("data/archive");
    assert!(
        Command::new("tar")
            .current_dir(source)
            .arg("-cf")
            .arg(&archive)
            .args(["--", "."])
            .status()
            .unwrap()
            .success()
    );
    let wrapper = fixture.0.join("tar-cipher");
    fs::write(&wrapper, format!("#!/bin/sh\ncat \"$2\"\nexit {exit}\n")).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    fixture.ok(&["config", "yadm.gpg-program", wrapper.to_str().unwrap()]);
}

#[test]
fn decrypt_does_not_install_when_cipher_emits_a_valid_tar_then_fails() {
    let fixture = TestHome::new();
    fixture.ok(&["init"]);
    let source = fixture.0.join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("secret"), b"replacement").unwrap();
    fs::write(source.join("added"), b"new secret").unwrap();
    let home = fixture.0.join("home");
    fs::write(home.join("secret"), b"original").unwrap();
    tar_cipher(&fixture, &source, 1);

    let output = fixture.run(&["decrypt"]);
    assert!(!output.status.success());
    assert_eq!(fs::read(home.join("secret")).unwrap(), b"original");
    assert!(!home.join("added").exists());
}

#[test]
fn decrypt_preflights_symlink_ancestors_before_installing_any_entry() {
    let fixture = TestHome::new();
    fixture.ok(&["init"]);
    let source = fixture.0.join("source");
    fs::create_dir_all(source.join("nested")).unwrap();
    fs::write(source.join("secret"), b"replacement").unwrap();
    fs::write(source.join("nested/secret"), b"replacement").unwrap();
    let home = fixture.0.join("home");
    let outside = fixture.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(home.join("secret"), b"original").unwrap();
    fs::write(outside.join("secret"), b"outside original").unwrap();
    symlink(&outside, home.join("nested")).unwrap();
    tar_cipher(&fixture, &source, 0);

    assert!(!fixture.run(&["decrypt"]).status.success());
    assert_eq!(fs::read(home.join("secret")).unwrap(), b"original");
    assert_eq!(
        fs::read(outside.join("secret")).unwrap(),
        b"outside original"
    );

    fs::remove_file(home.join("nested")).unwrap();
    fixture.ok(&["config", "yadm.auto-perms", "false"]);
    fixture.ok(&["decrypt"]);
    assert_eq!(
        fs::read(home.join("nested/secret")).unwrap(),
        b"replacement"
    );
    assert_eq!(mode(&home.join("nested")), mode(&source.join("nested")));
}

#[test]
fn decrypt_preserves_existing_directory_permissions() {
    let fixture = TestHome::new();
    fixture.ok(&["init"]);
    let source = fixture.0.join("source");
    fs::create_dir_all(source.join("nested")).unwrap();
    fs::set_permissions(source.join("nested"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(source.join("nested/secret"), b"restored").unwrap();
    let destination = fixture.0.join("home/nested");
    fs::create_dir(&destination).unwrap();
    fs::set_permissions(&destination, fs::Permissions::from_mode(0o700)).unwrap();
    tar_cipher(&fixture, &source, 0);

    fixture.ok(&["decrypt"]);
    assert_eq!(fs::read(destination.join("secret")).unwrap(), b"restored");
    assert_eq!(mode(&destination), 0o700);
}
