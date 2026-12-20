//! Exercise the actual POSIX installer with a canned release catalog, real
//! local fixture archives and a fake HOME. No network or real install.
#![cfg(unix)]

use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::{tempdir, TempDir};

const STABLE: &str = "v1.0.0";
const BETA: &str = "v1.1.0-beta.1";
const ARCHIVE: &str = "witdiff-x86_64-unknown-linux-gnu.tar.gz";

fn script(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Fixture {
    temp: TempDir,
    home: PathBuf,
    mock: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempdir().unwrap();
        let home = temp.path().join("home");
        let mock = temp.path().join("mock");
        fs::create_dir(&home).unwrap();
        fs::create_dir(&mock).unwrap();
        script(
            &mock.join("uname"),
            "#!/bin/sh\ncase \"$1\" in -s) echo Linux;; -m) echo x86_64;; *) exit 1;; esac\n",
        );
        script(
            &mock.join("curl"),
            r#"#!/bin/sh
set -eu
for arg do url=$arg; done
printf '%s\n' "$url" >> "$CATALOG/requested"
case "$url" in
  */releases/latest) printf '%s' "$LATEST_URL";;
  */releases) echo '[{"tag_name":"v1.1.0-beta.1","prerelease":true},{"tag_name":"v1.0.0","prerelease":false}]';;
  */releases/download/*)
    rel=${url##*/releases/download/}
    while [ "$1" != "-o" ]; do shift; done
    cp "$CATALOG/$rel" "$2";;
  *) exit 1;;
esac
"#,
        );
        for tag in [STABLE, BETA] {
            let dir = temp.path().join(tag);
            fs::create_dir(&dir).unwrap();
            script(
                &dir.join("witdiff"),
                &format!("#!/bin/sh\necho 'witdiff {}'\n", &tag[1..]),
            );
            assert!(Command::new("tar")
                .current_dir(&dir)
                .args(["-czf", ARCHIVE, "witdiff"])
                .status()
                .unwrap()
                .success());
            let hash = Command::new("sh").current_dir(&dir).args(["-c", r#"if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi"#, "sh", ARCHIVE]).output().unwrap();
            assert!(hash.status.success());
            fs::write(dir.join("SHA256SUMS"), hash.stdout).unwrap();
        }
        Self { temp, home, mock }
    }

    fn run(&self, args: &[&str], stable: Option<&str>) -> Output {
        let mut path = vec![self.mock.clone()];
        path.extend(env::split_paths(&env::var_os("PATH").unwrap()));
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../install.sh");
        Command::new("sh")
            .arg(script)
            .args(args)
            .env("HOME", &self.home)
            .env("PATH", env::join_paths(path).unwrap())
            .env("CATALOG", self.temp.path())
            .env(
                "LATEST_URL",
                stable
                    .map(|t| format!("https://github.com/TahsinArafat/WitDiff/releases/tag/{t}"))
                    .unwrap_or_default(),
            )
            .output()
            .unwrap()
    }

    fn requests(&self) -> String {
        fs::read_to_string(self.temp.path().join("requested")).unwrap_or_default()
    }

    fn installed(&self) -> String {
        let o = Command::new(self.home.join(".local/bin/witdiff"))
            .arg("--version")
            .output()
            .unwrap();
        assert!(o.status.success());
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    }
}

#[test]
fn a_newer_beta_cannot_replace_an_installed_stable_version() {
    let f = Fixture::new();
    fs::create_dir_all(f.home.join(".local/bin")).unwrap();
    script(
        &f.home.join(".local/bin/witdiff"),
        "#!/bin/sh\necho 'witdiff 0.9.0'\n",
    );
    let out = f.run(&[], Some(STABLE));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(f.installed(), "witdiff 1.0.0");
    let requests = f.requests();
    assert!(requests.contains("/releases/latest"));
    assert!(!requests.contains(BETA));
}

#[test]
fn an_exact_beta_tag_is_honored_without_discovery_and_not_silently_downgraded() {
    let f = Fixture::new();
    assert!(f.run(&["--version", BETA], Some(STABLE)).status.success());
    assert!(!f.requests().contains("/releases/latest"));
    assert_eq!(f.installed(), "witdiff 1.1.0-beta.1");
    let output = f.run(&[], Some(STABLE));
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--version"));
    assert_eq!(f.installed(), "witdiff 1.1.0-beta.1");
    assert!(f.run(&["--version", STABLE], Some(STABLE)).status.success());
    assert_eq!(f.installed(), "witdiff 1.0.0");
}

#[test]
fn no_stable_release_means_no_download_or_silent_prerelease() {
    let f = Fixture::new();
    for tag in [None, Some(BETA)] {
        assert!(!f.run(&[], tag).status.success());
        assert!(!f.home.join(".local/bin/witdiff").exists());
    }
    assert!(!f.requests().contains("/releases/download/"));
}

#[test]
fn uninstall_with_an_empty_explicit_destination_leaves_other_copies_alone() {
    let f = Fixture::new();
    assert!(f.run(&[], Some(STABLE)).status.success());
    let other = f.temp.path().join("other-location");
    let output = f.run(&["--to", other.to_str().unwrap(), "--uninstall"], None);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("nothing removed"));
    assert_eq!(f.installed(), "witdiff 1.0.0");
}
