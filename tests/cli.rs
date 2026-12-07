use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir();
        loop {
            let path = root.join(format!(
                "eave-test-{}-{}",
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

    fn command(&self, directory: &Path) -> Command {
        self.program(OsStr::new(env!("CARGO_BIN_EXE_eave")), directory)
    }

    fn program(&self, executable: &OsStr, directory: &Path) -> Command {
        let mut command = Command::new(executable);
        let path = std::env::var_os("PATH").unwrap();
        command
            .env_clear()
            .env("PATH", path)
            .env("LC_ALL", "C")
            .env("HOME", &self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .env("SHELL", "/bin/sh")
            .current_dir(directory);
        command
    }

    fn exec(&self, args: &[&str]) -> Output {
        self.command(&self.0).args(args).output().unwrap()
    }

    fn yadm(&self, args: &[&str]) -> Vec<u8> {
        ok(self.exec(args))
    }

    fn script(&self, relative: &str, body: &str) {
        let path = self.0.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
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
fn version_and_usage_identify_the_eave_command() {
    let home = Home::new();
    let version = home.yadm(&["--version"]);
    assert!(version.starts_with(b"eave version "));
    let help = home.exec(&["--help"]);
    assert!(help.stdout.starts_with(b"Usage: eave <command>"));
}

#[test]
fn prints_install_assets_without_creating_a_dotfiles_repository() {
    let home = Home::new();
    let completion = home.yadm(&["completion", "zsh"]);
    assert!(completion.ends_with(b"compdef _eave eave\n"));
    let man = home.yadm(&["man"]);
    assert!(man.starts_with(b".TH EAVE 1\n"));
    assert!(!home.0.join(".config").exists());
    assert!(!home.0.join(".local").exists());
    assert_eq!(home.exec(&["completion", "bash"]).status.code(), Some(1));
}

#[test]
fn list_respects_git_prefix_and_all_overrides_it() {
    let home = Home::new();
    home.yadm(&["init", "-b", "dotfiles"]);
    let sub = home.0.join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(home.0.join(".root"), "root").unwrap();
    fs::write(sub.join("with space"), "sub").unwrap();
    home.yadm(&["add", ".root", "sub/with space"]);
    assert_eq!(
        ok(home.command(&sub).arg("list").output().unwrap()),
        b"with space\n"
    );
    assert_eq!(
        ok(home.command(&sub).args(["list", "-a"]).output().unwrap()),
        b".root\nsub/with space\n"
    );
}

#[test]
fn config_routes_local_settings_and_git_aliases() {
    let home = Home::new();
    home.yadm(&["init"]);
    home.yadm(&["config", "yadm.auto-alt", "false"]);
    home.yadm(&["config", "local.class", "laptop"]);
    home.yadm(&["gitconfig", "alias.class", "config --get local.class"]);
    assert_eq!(home.yadm(&["class"]), b"laptop\n");
    assert_eq!(home.yadm(&["config", "yadm.auto-alt"]), b"false\n");
    assert!(!home.0.join(".git").exists());
}

#[test]
fn encryption_patterns_exclude_plaintext_before_the_first_stage() {
    for command in [&["add", "-A"][..], &["stage-all"], &["enter", "git add -A"]] {
        let home = Home::new();
        home.yadm(&["init"]);
        home.yadm(&["gitconfig", "alias.stage-all", "add -A"]);
        let patterns = home.0.join(".config/yadm/encrypt");
        fs::write(&patterns, "secret*\n!secret public\n").unwrap();
        fs::write(home.0.join("secret private"), "untracked plaintext").unwrap();
        fs::write(home.0.join("secret public"), "explicit exception").unwrap();

        home.yadm(command);
        let index = home.yadm(&["list", "-a"]);
        let mut paths = index.split(|&byte| byte == b'\n');
        assert!(
            paths.clone().any(|path| path == b"secret public"),
            "{command:?}"
        );
        assert!(
            !paths
                .clone()
                .any(|path| path.starts_with(b".local/share/yadm/repo.git/")),
            "{command:?}"
        );
        assert!(!paths.any(|path| path == b"secret private"), "{command:?}");
    }
}

#[test]
fn removing_encryption_patterns_removes_the_generated_git_exclusion() {
    let home = Home::new();
    home.yadm(&["init"]);
    let patterns = home.0.join(".config/yadm/encrypt");
    fs::write(&patterns, "was-private\n").unwrap();
    fs::write(home.0.join("was-private"), "example data").unwrap();
    home.yadm(&["add", "-A"]);
    assert!(!home.yadm(&["list", "-a"]).ends_with(b"was-private\n"));

    fs::remove_file(patterns).unwrap();
    home.yadm(&["add", "-A"]);
    assert!(home.yadm(&["list", "-a"]).ends_with(b"was-private\n"));
}

#[test]
fn failed_exclusion_refresh_does_not_stage_plaintext_on_retry() {
    let home = Home::new();
    home.yadm(&["init"]);
    let ignore = home.0.join(".local/share/yadm/repo.git/info/exclude");
    let previous = fs::read(&ignore).unwrap();
    fs::remove_file(&ignore).unwrap();
    fs::create_dir(&ignore).unwrap();
    fs::write(home.0.join(".config/yadm/encrypt"), "private\n").unwrap();
    fs::write(home.0.join("private"), "untracked plaintext").unwrap();
    fs::write(home.0.join("public"), "example data").unwrap();

    assert!(!home.exec(&["add", "-A"]).status.success());
    assert!(home.yadm(&["list", "-a"]).is_empty());
    fs::remove_dir(&ignore).unwrap();
    fs::write(ignore, previous).unwrap();
    home.yadm(&["add", "-A"]);
    let index = home.yadm(&["list", "-a"]);
    assert!(index.ends_with(b"public\n"));
    assert!(!index.split(|&b| b == b'\n').any(|file| file == b"private"));
}

#[test]
fn repository_storage_stays_untracked_when_auto_exclude_is_disabled() {
    let home = Home::new();
    let path = "state/[private]/repo?.git";
    home.yadm(&["--yadm-repo", path, "init"]);
    home.yadm(&["config", "yadm.auto-exclude", "false"]);
    fs::write(home.0.join(".config/yadm/encrypt"), "example-private\n").unwrap();
    fs::write(home.0.join("example-private"), "intentionally trackable").unwrap();

    home.yadm(&["--yadm-repo", path, "add", "-A"]);
    assert_eq!(
        home.yadm(&["--yadm-repo", path, "list", "-a"]),
        b".config/yadm/config\n.config/yadm/encrypt\nexample-private\n"
    );
}

#[test]
fn path_overrides_and_custom_worktree_do_not_use_home() {
    let home = Home::new();
    let work = home.0.join("work");
    fs::create_dir(&work).unwrap();
    home.yadm(&["--yadm-data", "state", "init", "-w", "work"]);
    fs::write(work.join(".file"), "tracked").unwrap();
    ok(home
        .command(&work)
        .args(["add", ".file", "--yadm-data", "../state"])
        .output()
        .unwrap());
    assert_eq!(
        home.yadm(&["--yadm-data", "state", "list", "-a"]),
        b".file\n"
    );
    assert!(!home.0.join(".ssh").exists());
    let mut expected = home.0.join("custom").as_os_str().as_bytes().to_vec();
    expected.push(b'\n');
    assert_eq!(
        home.yadm(&["introspect", "repo", "--yadm-repo", "custom"]),
        expected
    );
}

#[test]
fn failed_pre_hook_preserves_index_and_successful_post_hook_observes_exit() {
    let home = Home::new();
    home.yadm(&["init"]);
    fs::write(home.0.join("private file"), "contents").unwrap();
    home.script(".config/yadm/hooks/pre_add", "#!/bin/sh\nexit 42\n");
    assert_eq!(home.exec(&["add", "private file"]).status.code(), Some(42));
    assert!(home.yadm(&["list"]).is_empty());
    fs::remove_file(home.0.join(".config/yadm/hooks/pre_add")).unwrap();
    home.script(".config/yadm/hooks/post_add", "#!/bin/sh\nprintf '%s\\n%s\\n' \"$YADM_HOOK_EXIT\" \"$YADM_HOOK_FULL_COMMAND\" > \"$HOME/hook-result\"\nexit 9\n");
    home.yadm(&["add", "private file"]);
    assert_eq!(
        fs::read(home.0.join("hook-result")).unwrap(),
        b"0\nadd private\\ file\n"
    );
    assert_eq!(home.yadm(&["list"]), b"private file\n");
}

#[test]
fn clone_preserves_conflicts_and_can_skip_or_force_bootstrap() {
    let source = Home::new();
    source.yadm(&["init", "-b", "dotfiles"]);
    fs::write(source.0.join(".conflict"), "remote").unwrap();
    fs::write(source.0.join(".new"), "new").unwrap();
    source.yadm(&["add", ".conflict", ".new"]);
    source.yadm(&["commit", "-m", "fixture"]);
    let repo = source.yadm(&["introspect", "repo"]);
    let repo = str::from_utf8(&repo).unwrap().trim_end();
    for flag in ["--no-bootstrap", "--bootstrap"] {
        let destination = Home::new();
        fs::write(destination.0.join(".conflict"), "local").unwrap();
        destination.script(
            ".config/yadm/bootstrap",
            "#!/bin/sh\ntest -z \"${GIT_DIR+x}\" && touch \"$HOME/bootstrapped\"\n",
        );
        destination.yadm(&["clone", "-b", "dotfiles", flag, repo]);
        assert_eq!(fs::read(destination.0.join(".conflict")).unwrap(), b"local");
        assert_eq!(fs::read(destination.0.join(".new")).unwrap(), b"new");
        assert_eq!(
            destination.0.join("bootstrapped").exists(),
            flag == "--bootstrap"
        );
    }
}

#[test]
fn manages_alternates_and_protects_private_file_permissions() {
    let home = Home::new();
    home.yadm(&["init"]);
    home.yadm(&["config", "local.class", "laptop"]);
    fs::write(home.0.join(".setting##default"), "default").unwrap();
    fs::write(home.0.join(".setting##class.laptop"), "specific").unwrap();
    home.yadm(&["add", ".setting##default", ".setting##class.laptop"]);
    assert_eq!(fs::read(home.0.join(".setting")).unwrap(), b"specific");
    let private = home.0.join(".ssh/private");
    fs::write(&private, b"test").unwrap();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o644)).unwrap();
    home.yadm(&["perms"]);
    assert_eq!(
        fs::metadata(private).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn clean_is_blocked_and_init_does_not_discard_index_without_force() {
    let home = Home::new();
    home.yadm(&["init"]);
    fs::write(home.0.join(".tracked"), "tracked").unwrap();
    fs::write(home.0.join(".unmanaged"), "unmanaged").unwrap();
    home.yadm(&["add", ".tracked"]);
    let clean = home.exec(&["clean", "-fdx"]);
    assert_eq!(clean.status.code(), Some(1));
    assert_eq!(fs::read(home.0.join(".unmanaged")).unwrap(), b"unmanaged");
    assert_eq!(home.exec(&["init"]).status.code(), Some(1));
    assert_eq!(home.yadm(&["list"]), b".tracked\n");
    home.yadm(&["init", "-f"]);
    assert!(home.yadm(&["list"]).is_empty());
    assert_eq!(fs::read(home.0.join(".tracked")).unwrap(), b"tracked");
}

#[test]
fn upgrades_legacy_data_without_recreating_the_index() {
    let home = Home::new();
    home.yadm(&["--yadm-data", ".yadm", "init"]);
    fs::write(home.0.join(".tracked"), "tracked").unwrap();
    home.yadm(&["--yadm-data", ".yadm", "add", ".tracked"]);
    fs::write(home.0.join(".yadm/files.gpg"), "legacy archive").unwrap();
    home.yadm(&["upgrade"]);
    assert_eq!(home.yadm(&["list"]), b".tracked\n");
    assert_eq!(
        fs::read(home.0.join(".local/share/yadm/archive")).unwrap(),
        b"legacy archive"
    );
    assert!(!home.0.join(".yadm/repo.git").exists());
}

#[test]
#[ignore = "requires upstream yadm 3.5.0; run with a release build for meaningful timings"]
fn upstream_compatibility_and_startup_cost() {
    let home = Home::new();
    let upstream = std::env::var_os("YADM_UPSTREAM")
        .expect("set YADM_UPSTREAM to the upstream yadm executable");
    let old = |args: &[&str]| {
        home.program(&upstream, &home.0)
            .args(args)
            .output()
            .unwrap()
    };
    let version = ok(old(&["version"]));
    assert!(version.ends_with(b"yadm version 3.5.0\n"), "{version:?}");
    ok(old(&["init", "-b", "dotfiles"]));
    fs::create_dir(home.0.join("dotfiles")).unwrap();
    for i in 0..32 {
        fs::write(home.0.join(format!("dotfiles/dotfile-{i}")), "example\n").unwrap();
    }
    home.yadm(&["add", "dotfiles"]);
    ok(old(&["commit", "-m", "fixture"]));
    fs::write(home.0.join("dotfiles/dotfile-0"), "modified\n").unwrap();
    for args in [
        &["status", "--porcelain=v1"][..],
        &["list", "-a"],
        &["introspect", "commands"],
        &["introspect", "configs"],
        &["introspect", "switches"],
        &["introspect", "repo"],
    ] {
        assert_eq!(home.yadm(args), ok(old(args)), "{args:?}");
    }
    println!("Command\tUpstream median (ms)\tRust median (ms)");
    for args in [
        &["status", "--porcelain=v1"][..],
        &["list", "-a"],
        &["version"],
    ] {
        let mut old_times = [0.0f64; 9];
        let mut new_times = [0.0f64; 9];
        for (old_time, new_time) in old_times.iter_mut().zip(&mut new_times) {
            let start = Instant::now();
            ok(old(args));
            *old_time = start.elapsed().as_secs_f64() * 1_000.0;
            let start = Instant::now();
            home.yadm(args);
            *new_time = start.elapsed().as_secs_f64() * 1_000.0;
        }
        old_times.sort_by(f64::total_cmp);
        new_times.sort_by(f64::total_cmp);
        println!(
            "{}\t{:.2}\t{:.2}",
            args.join(" "),
            old_times[4],
            new_times[4]
        );
    }
    home.script(
        "openssl-fixture",
        "#!/bin/sh\nexec openssl \"$@\" -pass pass:interop-fixture\n",
    );
    let cipher = home.0.join("openssl-fixture");
    home.yadm(&["config", "yadm.cipher", "openssl"]);
    home.yadm(&["config", "yadm.openssl-program", cipher.to_str().unwrap()]);
    fs::write(home.0.join(".config/yadm/encrypt"), ".fixture-secret\n").unwrap();
    let secret = home.0.join(".fixture-secret");
    fs::write(&secret, b"interoperable archive fixture").unwrap();
    ok(old(&["encrypt"]));
    fs::remove_file(&secret).unwrap();
    home.yadm(&["decrypt"]);
    assert_eq!(fs::read(&secret).unwrap(), b"interoperable archive fixture");
    home.yadm(&["encrypt"]);
    fs::remove_file(&secret).unwrap();
    ok(old(&["decrypt"]));
    assert_eq!(fs::read(&secret).unwrap(), b"interoperable archive fixture");
}
