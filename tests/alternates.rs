use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("yadm-alternates-{}-{id}", std::process::id()));
            match fs::create_dir(&path) {
                Ok(()) => {
                    let home = Self(path);
                    home.yadm(["init"]);
                    home.yadm(["config", "yadm.auto-alt", "false"]);
                    return home;
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => panic!("{err}"),
            }
        }
    }

    fn yadm<const N: usize>(&self, args: [&str; N]) -> Vec<u8> {
        let output = Command::new(env!("CARGO_BIN_EXE_eave"))
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .env("XDG_CONFIG_HOME", self.0.join(".config"))
            .env("XDG_DATA_HOME", self.0.join(".local/share"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    fn put(&self, path: &str, content: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn directory_alternates_and_encrypted_sources_follow_matching_conditions() {
    let home = Home::new();
    home.yadm(["config", "local.class", "Work"]);
    home.yadm(["config", "local.os", "Linux"]);
    let variant = ".config/yadm/alt/nested/dir##c.WORK,~o.Darwin/item";
    home.put(variant, "directory alternate");
    home.put("choice##default", "fallback");
    home.put("choice##o.Linux", "one condition");
    home.put("choice##c.Work,o.Linux,e.txt", "two conditions");
    home.put("secret##c.Work", "encrypted alternate");
    home.put("ignored##default", "excluded from encryption");
    home.put(
        ".config/yadm/encrypt",
        "secret##*\nignored##*\n!ignored##*\n",
    );
    let exclude = ".local/share/yadm/repo.git/info/exclude";
    home.put(exclude, "/manual-ignore\n");
    home.yadm([
        "add",
        "--",
        variant,
        "choice##default",
        "choice##o.Linux",
        "choice##c.Work,o.Linux,e.txt",
    ]);
    home.yadm(["alt"]);

    assert_eq!(
        fs::read_link(home.0.join("nested/dir")).unwrap(),
        Path::new("../.config/yadm/alt/nested/dir##c.WORK,~o.Darwin")
    );
    assert_eq!(
        fs::read_to_string(home.0.join("nested/dir/item")).unwrap(),
        "directory alternate"
    );
    assert_eq!(
        fs::read_to_string(home.0.join("choice")).unwrap(),
        "two conditions"
    );
    assert_eq!(
        fs::read_to_string(home.0.join("secret")).unwrap(),
        "encrypted alternate"
    );
    assert!(!home.0.join("ignored").exists());
    assert_eq!(
        home.yadm([
            "check-ignore",
            "choice",
            "nested/dir",
            "secret",
            "manual-ignore"
        ]),
        b"choice\nnested/dir\nsecret\nmanual-ignore\n",
    );

    home.yadm(["config", "local.class", "Travel"]);
    home.yadm(["alt"]);
    assert!(!home.0.join("nested/dir").is_symlink());
    assert!(!home.0.join("secret").is_symlink());
    assert_eq!(
        fs::read_to_string(home.0.join("choice")).unwrap(),
        "one condition"
    );
    let excludes = fs::read_to_string(home.0.join(exclude)).unwrap();
    assert!(excludes.contains("/manual-ignore\n"));
    assert!(!excludes.contains("/nested/dir\n"));
    assert!(!excludes.contains("/secret\n"));
}

#[test]
fn template_replaces_a_link_and_renders_nested_conditions_and_include() {
    let home = Home::new();
    home.yadm(["config", "local.class", "Ops"]);
    home.yadm(["config", "--add", "local.class", "Road"]);
    home.yadm(["config", "local.os", "Linux"]);
    home.yadm(["config", "local.user", "test-user"]);
    home.put("settings##os.Linux,user.test-user", "old source");
    home.put(
        "settings##template",
        concat!(
            "{% if yadm.class == \"ops\" %}\n",
            "  {% if yadm.user != \"{{yadm.os}}\" %}\n",
            "  {% include \"{{yadm.os}}.part\" %}\n",
            "  {% else %}\nwrong nested branch\n  {% endif %}\n",
            "{% else %}\nwrong outer branch\n{% endif %}\n",
        ),
    );
    home.put("Linux.part", "{{yadm.class}}: {{yadm.classes}}\n");
    fs::set_permissions(
        home.0.join("settings##template"),
        fs::Permissions::from_mode(0o751),
    )
    .unwrap();
    symlink("settings##os.Linux,user.test-user", home.0.join("settings")).unwrap();
    home.yadm([
        "add",
        "--",
        "settings##os.Linux,user.test-user",
        "settings##template",
    ]);
    home.yadm(["alt"]);

    let output = home.0.join("settings");
    assert!(!output.is_symlink());
    assert_eq!(fs::read_to_string(&output).unwrap(), "Road: Ops\nRoad\n");
    assert_eq!(
        fs::metadata(output).unwrap().permissions().mode() & 0o777,
        0o751
    );
    assert_eq!(
        fs::read_to_string(home.0.join("settings##os.Linux,user.test-user")).unwrap(),
        "old source"
    );
}
