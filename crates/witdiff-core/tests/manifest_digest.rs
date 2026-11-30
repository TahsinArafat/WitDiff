//! The strong input identity must distinguish materially different inputs.
//!
//! These tests exercise `digest::collect_manifest` against real temporary Git
//! repositories, because the defects they guard were about reading the wrong
//! revision (the base) instead of the working tree that was verified.

use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;
use witdiff_core::config::Config;
use witdiff_core::git::GitRepo;

struct Repo {
    dir: TempDir,
}

impl Repo {
    fn new() -> Self {
        let dir = TempDir::new().expect("temp dir");
        run(dir.path(), &["git", "init", "-q"]);
        run(
            dir.path(),
            &["git", "config", "user.email", "t@example.com"],
        );
        run(dir.path(), &["git", "config", "user.name", "test"]);
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::create_dir_all(dir.path().join("tests")).unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(dir.path().join("src/lib.rs"), "pub fn f() -> i32 { 1 }\n").unwrap();
        fs::write(
            dir.path().join("tests/a.rs"),
            "#[test]\nfn a() { assert_eq!(1, 1); }\n",
        )
        .unwrap();
        run(dir.path(), &["git", "add", "-A"]);
        run(dir.path(), &["git", "commit", "-qm", "base"]);
        Self { dir }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn repo(&self) -> GitRepo {
        GitRepo::discover(self.path()).expect("discover")
    }

    fn base_sha(&self) -> String {
        self.repo().head_commit().expect("head")
    }

    fn commit(&self, message: &str) {
        run(self.path(), &["git", "add", "-A"]);
        run(self.path(), &["git", "commit", "-qm", message]);
    }

    fn write(&self, relative: &str, content: &str) {
        let path = self.path().join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }

    fn write_bytes(&self, relative: &str, content: &[u8]) {
        let path = self.path().join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }
}

fn run(directory: &Path, args: &[&str]) {
    let output = Command::new(args[0])
        .args(&args[1..])
        .current_dir(directory)
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn command() -> Vec<String> {
    vec!["cargo".to_owned(), "test".to_owned()]
}

fn identity(repo: &GitRepo, config: &Config, base_sha: &str) -> String {
    let matcher = config.test_matcher().expect("matcher");
    let head = repo.head_commit().expect("head");
    let changed = repo.changed_files(base_sha, &matcher).expect("changed");
    let manifest = witdiff_core::digest::collect_manifest(
        repo,
        base_sha,
        "HEAD",
        &head,
        &command(),
        "full_suite",
        config,
        &changed,
    )
    .expect("manifest");
    witdiff_core::digest::manifest_digest(&manifest)
}

#[test]
fn identical_inputs_produce_an_identical_identity() {
    let fixture = Repo::new();
    let repo = fixture.repo();
    let base = fixture.base_sha();
    let config = Config::default();
    fixture.write("src/lib.rs", "pub fn f() -> i32 { 2 }\n");
    assert_eq!(
        identity(&repo, &config, &base),
        identity(&repo, &config, &base)
    );
}

/// The P0 defect: production content was read from base, so two different
/// uncommitted production trees under one HEAD shared a digest.
#[test]
fn same_head_different_uncommitted_production_differs() {
    let fixture = Repo::new();
    let repo = fixture.repo();
    let base = fixture.base_sha();
    let config = Config::default();

    fixture.write("src/lib.rs", "pub fn f() -> i32 { 2 }\n");
    let first = identity(&repo, &config, &base);
    fixture.write("src/lib.rs", "pub fn f() -> i32 { 999 }\n");
    let second = identity(&repo, &config, &base);

    assert_ne!(
        first, second,
        "two different uncommitted production trees must not share an identity"
    );
}

#[test]
fn untracked_added_production_differs() {
    let fixture = Repo::new();
    let repo = fixture.repo();
    let base = fixture.base_sha();
    let config = Config::default();

    fixture.write("src/new_module.rs", "pub fn g() -> i32 { 1 }\n");
    let first = identity(&repo, &config, &base);
    fixture.write("src/new_module.rs", "pub fn g() -> i32 { 2 }\n");
    let second = identity(&repo, &config, &base);

    assert_ne!(first, second, "an untracked production file must be bound");
}

#[test]
fn deleted_production_differs() {
    let fixture = Repo::new();
    let repo = fixture.repo();
    let base = fixture.base_sha();
    let config = Config::default();

    let present = identity(&repo, &config, &base);
    fs::remove_file(fixture.path().join("src/lib.rs")).unwrap();
    let deleted = identity(&repo, &config, &base);

    assert_ne!(
        present, deleted,
        "deleting a production file is an input change"
    );
}

/// An inline `#[cfg(test)]` body lives in a production file. Because the
/// manifest hashes working-tree production, editing the module changes it.
#[test]
fn inline_test_body_differs() {
    let fixture = Repo::new();
    let base = fixture.base_sha();
    let config = Config::default();
    let module = |expected: i32| {
        format!(
            "#[cfg(test)]\nmod tests {{\n    #[test]\n    fn t() {{ assert_eq!(super::f(), {expected}); }}\n}}\n"
        )
    };

    fixture.write("src/lib.rs", &module(1));
    let repo = fixture.repo();
    let first = identity(&repo, &config, &base);
    fixture.write("src/lib.rs", &module(2));
    let second = identity(&repo, &config, &base);

    assert_ne!(first, second, "an inline test body change must be bound");
}

#[test]
fn binary_content_differs() {
    let fixture = Repo::new();
    let repo = fixture.repo();
    let base = fixture.base_sha();
    let config = Config::default();

    fixture.write_bytes("src/blob.bin", &[0x00, 0xff, 0x10]);
    let first = identity(&repo, &config, &base);
    fixture.write_bytes("src/blob.bin", &[0x00, 0xfe, 0x10]);
    let second = identity(&repo, &config, &base);

    assert_ne!(first, second, "binary content must be hashed as bytes");
}

#[cfg(unix)]
#[test]
fn executable_bit_differs() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Repo::new();
    let repo = fixture.repo();
    let base = fixture.base_sha();
    let config = Config::default();

    fixture.write("src/tool.sh", "#!/bin/sh\nexit 0\n");
    let plain = identity(&repo, &config, &base);
    let mut permissions = fs::metadata(fixture.path().join("src/tool.sh"))
        .unwrap()
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(fixture.path().join("src/tool.sh"), permissions).unwrap();
    let executable = identity(&repo, &config, &base);

    assert_ne!(plain, executable, "the executable bit is part of the input");
}

#[cfg(unix)]
#[test]
fn symlink_target_differs() {
    use std::os::unix::fs::symlink;
    let fixture = Repo::new();
    let repo = fixture.repo();
    let base = fixture.base_sha();
    let config = Config::default();

    fs::write(fixture.path().join("src/one.txt"), "one").unwrap();
    fs::write(fixture.path().join("src/two.txt"), "two").unwrap();
    symlink("one.txt", fixture.path().join("src/link.txt")).unwrap();
    let first = identity(&repo, &config, &base);
    fs::remove_file(fixture.path().join("src/link.txt")).unwrap();
    symlink("two.txt", fixture.path().join("src/link.txt")).unwrap();
    let second = identity(&repo, &config, &base);

    assert_ne!(first, second, "a symlink is identified by its target");
}

/// A moving base ref names a different commit, so the identity must move too.
#[test]
fn base_ref_advance_changes_identity() {
    let fixture = Repo::new();
    let first_base = fixture.base_sha();
    let config = Config::default();

    let first = identity(&fixture.repo(), &config, &first_base);

    fixture.write("src/lib.rs", "pub fn f() -> i32 { 7 }\n");
    fixture.commit("advance");
    let second_base = fixture.base_sha();
    assert_ne!(first_base, second_base);
    let second = identity(&fixture.repo(), &config, &second_base);

    assert_ne!(
        first, second,
        "the resolved base commit is part of the identity"
    );
}

/// Freshness is judged against the recorded manifest, so editing a named input
/// changes the recomputed digest.
#[test]
fn recomputing_a_recorded_manifest_detects_an_edit() {
    let fixture = Repo::new();
    let repo = fixture.repo();
    let base = fixture.base_sha();
    let config = Config::default();
    fixture.write("src/lib.rs", "pub fn f() -> i32 { 2 }\n");
    let matcher = config.test_matcher().unwrap();
    let changed = repo.changed_files(&base, &matcher).unwrap();
    let manifest = witdiff_core::digest::collect_manifest(
        &repo,
        &base,
        "HEAD",
        &repo.head_commit().unwrap(),
        &command(),
        "full_suite",
        &config,
        &changed,
    )
    .unwrap();
    let recorded = witdiff_core::digest::manifest_digest(&manifest);

    fixture.write("src/lib.rs", "pub fn f() -> i32 { 3 }\n");
    let recomputed = witdiff_core::digest::recompute_manifest(&repo, &manifest).unwrap();
    assert_ne!(
        recorded,
        witdiff_core::digest::manifest_digest(&recomputed),
        "a changed input must change the recomputed digest"
    );
}
