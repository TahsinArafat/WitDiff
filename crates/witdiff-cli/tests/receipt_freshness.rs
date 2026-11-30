//! `witdiff receipt` must judge freshness from the recorded inputs, not from the
//! current configuration or the weaker legacy digest.

#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::json;
use tempfile::TempDir;
use witdiff_core::config::Config;
use witdiff_core::git::GitRepo;

fn run(directory: &Path, args: &[&str]) {
    let output = Command::new(args[0])
        .args(&args[1..])
        .current_dir(directory)
        .output()
        .expect("spawn");
    assert!(output.status.success(), "{args:?} failed");
}

#[test]
fn a_targeted_receipt_stays_current_when_config_changes() {
    let directory = TempDir::new().unwrap();
    let root = directory.path();
    run(root, &["git", "init", "-q"]);
    run(root, &["git", "config", "user.email", "t@example.com"]);
    run(root, &["git", "config", "user.name", "test"]);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join(".gitignore"), ".witdiff/\nwitdiff.toml\n").unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn f() -> i32 { 1 }\n").unwrap();
    run(root, &["git", "add", "-A"]);
    run(root, &["git", "commit", "-qm", "base"]);

    let repo = GitRepo::discover(root).unwrap();
    let head = repo.head_commit().unwrap();
    let base_sha = repo.resolve_revision("HEAD").unwrap();
    let config = Config::load(root).unwrap();
    let matcher = config.test_matcher().unwrap();
    let changed = repo.changed_files(&base_sha, &matcher).unwrap();
    let manifest = witdiff_core::digest::collect_manifest(
        &repo,
        &base_sha,
        "HEAD",
        &head,
        &config.verification.test_command,
        "full_suite",
        &config,
        &changed,
    )
    .unwrap();
    let inputs_digest = witdiff_core::digest::manifest_digest(&manifest);
    let fingerprint = repo.workspace_fingerprint(&base_sha).unwrap();

    let receipt = json!({
        "schema_version": "witdiff.receipt.v1",
        "generated_at": "2024-01-01T00:00:00Z",
        "status": "not_verified",
        "reason": "base_also_passes",
        "repo_root": root.display().to_string(),
        "base": "HEAD",
        "base_commit": base_sha,
        "head_commit": head,
        "workspace_fingerprint_before": fingerprint,
        "workspace_fingerprint_after": fingerprint,
        "evidence_fresh": true,
        "changed_files": [],
        "changed_test_files": [],
        "integrity_findings": [],
        "head_run": {
            "command": ["cargo", "test"], "cwd": root.display().to_string(), "success": true,
            "exit_code": 0, "duration_ms": 1, "stdout": "", "stderr": "", "failure_kind": null
        },
        "base_control_run": null,
        "base_run": null,
        "red_green_proven": false,
        "notes": [],
        "waivers": [],
        "test_selection": "targeted",
        "effective_test_command": ["cargo", "test", "--test", "changed"],
        // Deliberately does not match any recomputation: the legacy digest is
        // the weaker identity and must not decide freshness when a manifest is
        // present.
        "verification_digest": "legacy-sentinel-that-never-matches",
        "inputs_digest": inputs_digest,
        "input_manifest": serde_json::to_value(&manifest).unwrap()
    });
    fs::create_dir_all(root.join(".witdiff")).unwrap();
    fs::write(
        root.join(".witdiff/receipt.json"),
        serde_json::to_vec_pretty(&receipt).unwrap(),
    )
    .unwrap();

    // Change the configuration after the receipt was written. The old code
    // recomputed the legacy digest with the *current* command and reported the
    // receipt stale. The file is gitignored, so it does not move the workspace
    // fingerprint; only the loaded configuration changes.
    fs::write(
        root.join("witdiff.toml"),
        "[verification]\ntest_command = [\"cargo\", \"test\", \"--release\"]\n",
    )
    .unwrap();

    // The manifest still names the inputs that were executed, and the working
    // tree is unchanged, so the receipt is current.

    let output = Command::new(env!("CARGO_BIN_EXE_witdiff"))
        .args(["receipt", "--json"])
        .current_dir(root)
        .output()
        .expect("run witdiff receipt");
    assert!(
        output.status.success(),
        "receipt must succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).expect("valid JSON");
    assert_eq!(
        document["receipt_current"], true,
        "the recorded manifest still matches, so the receipt must be current: {document}"
    );
}
