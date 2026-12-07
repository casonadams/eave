use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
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
