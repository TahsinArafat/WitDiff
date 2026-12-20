//! Ownership checks must agree at the entry points users actually run.
#![cfg(unix)]

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use tempfile::TempDir;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

const CLAUDE: &str = ".claude/skills/witdiff/SKILL.md";
const GLOBAL_PLUGIN: &str = ".config/opencode/plugins/witdiff.ts";
const GLOBAL_SKILL: &str = ".config/opencode/skills/witdiff/SKILL.md";
const PROJECT_PLUGIN: &str = ".opencode/plugins/witdiff.ts";
const PROJECT_SKILL: &str = ".opencode/skills/witdiff/SKILL.md";
const CURSOR: &str = ".cursor/rules/witdiff.mdc";
const GLOBAL_RECORD: &str = ".witdiff/integrations-v1/global";
const PROJECT_RECORD: &str = ".witdiff/integrations-v1/project";

struct Fixture {
    _temp: TempDir,
    project: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let project = temp.path().join("sample project");
        let home = temp.path().join("sample home");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&home).unwrap();
        Self {
            _temp: temp,
            home,
            project,
        }
    }

    fn shell(&self) -> Command {
        let mut command = Command::new("/bin/sh");
        command
            .current_dir(&self.project)
            .env("HOME", &self.home)
            // No real harness (including Pi) or network fixture is on PATH.
            .env("PATH", "/usr/bin:/bin")
            .env("WITDIFF_INSTALL_ALL", "1");
        command
    }

    fn installer(&self, args: &[&str]) -> Output {
        let output = self
            .shell()
            .arg(root().join("integrations/install.sh"))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        output
    }

    fn cli(&self, args: &[&str], name: &str) -> Output {
        let bin = self.home.join(name);
        fs::copy(env!("CARGO_BIN_EXE_witdiff"), &bin).unwrap();
        let output = Command::new(bin)
            .current_dir(&self.project)
            .env("HOME", &self.home)
            .arg("uninstall")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        output
    }

    fn fallback(&self, args: &[&str]) -> Output {
        let output = self
            .shell()
            .arg(root().join("uninstall.sh"))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        output
    }
}

fn put(path: &Path, data: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

#[test]
fn shell_uninstall_keeps_preexisting_edited_and_extra_files() {
    let f = Fixture::new();
    // Even byte-identical pre-existing files must remain unrecorded on re-run.
    let shipped = fs::read(root().join("integrations/claude/skills/witdiff/SKILL.md")).unwrap();
    put(&f.project.join(CLAUDE), &shipped);
    f.installer(&[]);
    assert!(!f.project.join(PROJECT_RECORD).join("claude-skill").exists());

    let plugin = f.project.join(PROJECT_PLUGIN);
    let mut edited = fs::read(&plugin).unwrap();
    edited[0] ^= 1; // same length, different bytes
    put(&plugin, &edited);
    let extra = f.project.join(".opencode/skills/witdiff/my-notes.md");
    put(&extra, b"Project notes");
    f.installer(&[]);

    let dry_run = f.installer(&["--uninstall", "--dry-run"]);
    assert!(String::from_utf8_lossy(&dry_run.stdout).contains("Nothing was changed"));
    assert!(f.project.join(PROJECT_SKILL).is_file());
    assert!(f.project.join(CURSOR).is_file());

    // Exercise the documented piped uninstall. It must not fetch source.
    let mut child = f
        .shell()
        .args(["-s", "--", "--uninstall"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let text = fs::read(root().join("integrations/install.sh")).unwrap();
    child.stdin.take().unwrap().write_all(&text).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let log = String::from_utf8_lossy(&output.stdout);
    assert!(!log.contains("Downloading"), "{log}");
    assert!(
        log.contains("kept (unrecorded)") && log.contains("kept (modified)"),
        "{log}"
    );
    assert_eq!(fs::read(f.project.join(CLAUDE)).unwrap(), shipped);
    assert_eq!(fs::read(&plugin).unwrap(), edited);
    assert_eq!(fs::read(&extra).unwrap(), b"Project notes");
    assert!(!f.project.join(PROJECT_SKILL).exists());
    assert!(!f.project.join(CURSOR).exists());
    assert!(!f.project.join(PROJECT_RECORD).join("cursor-rule").exists());
}

#[test]
fn cli_respects_both_install_scopes_and_never_follows_a_linked_config() {
    let f = Fixture::new();
    f.installer(&[]);
    f.installer(&["--global"]);

    let extra = f.project.join(".claude/skills/witdiff/notes.md");
    put(&extra, b"Project notes");
    // A dotfile manager moves this config and puts a symlink in its old place.
    // The CLI must not touch an integration outside the selected scope.
    let linked_config = f.project.join(".opencode");
    let stored_config = f._temp.path().join("linked agent configuration");
    fs::rename(&linked_config, &stored_config).unwrap();
    std::os::unix::fs::symlink(&stored_config, &linked_config).unwrap();

    put(&f.home.join(GLOBAL_PLUGIN), b"Edited home plugin");
    let dry_run = f.cli(&["--dry-run"], "witdiff-dry-run");
    assert!(String::from_utf8_lossy(&dry_run.stdout).contains("Nothing was changed"));
    assert!(f.home.join(GLOBAL_SKILL).is_file());
    assert!(f.project.join(CLAUDE).is_file());

    f.cli(&[], "witdiff-for-removal");
    assert!(!f.home.join("witdiff-for-removal").exists());
    assert!(!f.home.join(CLAUDE).exists());
    assert!(!f.home.join(GLOBAL_SKILL).exists());
    assert!(!f.project.join(CLAUDE).exists());
    assert!(!f.project.join(CURSOR).exists());
    assert_eq!(fs::read(&extra).unwrap(), b"Project notes");
    assert_eq!(
        fs::read(f.home.join(GLOBAL_PLUGIN)).unwrap(),
        b"Edited home plugin"
    );
    assert!(stored_config.join("plugins/witdiff.ts").exists());
}

#[test]
fn standalone_uninstall_uses_home_records_and_dry_run_is_read_only() {
    let f = Fixture::new();
    let legacy = f.home.join(CLAUDE);
    put(&legacy, b"Unrecorded install");
    f.installer(&["--global"]);
    f.installer(&[]);
    let extra = f.home.join(".config/opencode/skills/witdiff/extra.md");
    put(&extra, b"Unrelated accompanying file");
    put(&f.home.join(GLOBAL_PLUGIN), b"Edited home plugin");
    fs::create_dir_all(f.home.join(".cursor/rules")).unwrap();

    let dry_run = f.fallback(&[]);
    assert!(String::from_utf8_lossy(&dry_run.stdout).contains("Dry run"));
    assert!(f.home.join(GLOBAL_SKILL).exists());
    assert!(f.home.join(GLOBAL_RECORD).join("opencode-skill").exists());
    assert!(f.home.join(".cursor/rules").is_dir());

    f.fallback(&["--execute"]);
    assert!(!f.home.join(GLOBAL_SKILL).exists());
    assert_eq!(fs::read(&legacy).unwrap(), b"Unrecorded install");
    assert_eq!(fs::read(&extra).unwrap(), b"Unrelated accompanying file");
    assert_eq!(
        fs::read(f.home.join(GLOBAL_PLUGIN)).unwrap(),
        b"Edited home plugin"
    );
    assert!(
        f.project.join(CURSOR).exists(),
        "fallback manages home only"
    );
}
