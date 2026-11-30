//! A test that cannot be transplanted must be reported, and a sandbox that is
//! configured but unusable must be refused rather than silently skipped.

use std::fs;
use std::path::Path;
use std::process::Command;

use tempfile::TempDir;
use witdiff_core::config::VerificationConfig;
use witdiff_core::git::GitRepo;
use witdiff_core::runner::Sandbox;

fn run(directory: &Path, args: &[&str]) {
    let output = Command::new(args[0])
        .args(&args[1..])
        .current_dir(directory)
        .output()
        .expect("spawn");
    assert!(output.status.success(), "{args:?} failed");
}

#[test]
fn untransplantable_untracked_tests_are_reported_not_dropped() {
    let directory = TempDir::new().unwrap();
    let root = directory.path();
    run(root, &["git", "init", "-q"]);
    run(root, &["git", "config", "user.email", "t@example.com"]);
    run(root, &["git", "config", "user.name", "test"]);
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::write(root.join("tests/good.rs"), "#[test]\nfn ok() {}\n").unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname=\"x\"\nversion=\"0.1.0\"\n",
    )
    .unwrap();
    run(root, &["git", "add", "-A"]);
    run(root, &["git", "commit", "-qm", "base"]);

    // A symlink whose target does not exist is not a file that can be copied.
    #[cfg(unix)]
    std::os::unix::fs::symlink("does-not-exist", root.join("tests/broken.rs")).unwrap();

    let worktree = directory.path().join("base-worktree");
    fs::create_dir_all(&worktree).unwrap();

    let repo = GitRepo::discover(root).unwrap();
    #[cfg(unix)]
    let files = vec![
        "tests/good.rs".to_owned(),
        "tests/missing.rs".to_owned(),
        "tests/broken.rs".to_owned(),
        "../escape.rs".to_owned(),
    ];
    #[cfg(not(unix))]
    let files = vec![
        "tests/good.rs".to_owned(),
        "tests/missing.rs".to_owned(),
        "../escape.rs".to_owned(),
    ];

    let incomplete = repo
        .copy_untracked_files(&worktree, &files)
        .expect("copy attempt");

    assert!(
        worktree.join("tests/good.rs").is_file(),
        "a real test is copied"
    );
    assert!(
        incomplete.contains(&"tests/missing.rs".to_owned()),
        "a missing test must be reported: {incomplete:?}"
    );
    assert!(
        incomplete.contains(&"../escape.rs".to_owned()),
        "a path escaping the worktree must be refused: {incomplete:?}"
    );
    #[cfg(unix)]
    assert!(
        incomplete.contains(&"tests/broken.rs".to_owned()),
        "a broken symlink must be reported: {incomplete:?}"
    );
    assert!(
        !directory.path().join("escape.rs").exists(),
        "nothing may be written outside the worktree"
    );
}

#[test]
fn a_configured_but_empty_sandbox_is_refused() {
    let mut config = VerificationConfig::default();
    assert!(
        Sandbox::validate_config(&config).is_ok(),
        "unset is deliberate"
    );

    config.sandbox_image = Some(String::new());
    assert!(
        Sandbox::validate_config(&config).is_err(),
        "an empty image must not silently run on the host"
    );

    config.sandbox_image = Some("   ".to_owned());
    assert!(
        Sandbox::validate_config(&config).is_err(),
        "whitespace is empty"
    );

    config.sandbox_image = Some("alpine:3.19".to_owned());
    assert!(Sandbox::validate_config(&config).is_ok());
}
