//! Exercise the reusable workflow's actual verify step without GitHub or a
//! network. A passing gate must leave an uploadable receipt, not just exit 0.
#![cfg(unix)]

use std::{collections::BTreeMap, fs, path::Path, process::Command};

use tempfile::TempDir;

fn step<'a>(workflow: &'a str, name: &str) -> &'a str {
    workflow
        .split_once(&format!("      - name: {name}\n"))
        .unwrap_or_else(|| panic!("workflow is missing {name}"))
        .1
        .split("\n      - ")
        .next()
        .unwrap()
}

fn checkout_path<'a>(workflow: &'a str, name: &str) -> &'a str {
    step(workflow, name)
        .lines()
        .find_map(|line| line.trim().strip_prefix("path: "))
        .expect("checkout must have its own path")
}

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "WitDiff Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "WitDiff Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn reusable_verify_step_keeps_its_tool_and_receipts_out_of_the_candidate() {
    let workflow = include_str!("../../../.github/workflows/witdiff.yml");
    assert!(step(workflow, "Upload the receipt")
        .contains("path: ${{ steps.verify.outputs.receipt_path }}"));
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("job workspace");
    let runner_temp = temp.path().join("runner temp");
    let candidate = workspace.join(checkout_path(
        workflow,
        "Check out the candidate repository",
    ));
    let tool = workspace.join(checkout_path(workflow, "Check out WitDiff"));
    assert_eq!(candidate.parent(), tool.parent());
    assert_ne!(candidate, tool);
    let release = tool.join("target/release");
    fs::create_dir_all(&release).unwrap();
    fs::copy(env!("CARGO_BIN_EXE_witdiff"), release.join("witdiff")).unwrap();
    // It matters that this is a real second Git repo, not just a directory.
    git(&tool, &["init", "-q"]);
    fs::write(tool.join("README"), "test tool checkout\n").unwrap();
    git(&tool, &["add", "README"]);
    git(&tool, &["commit", "-qm", "tool"]);
    fs::create_dir_all(&runner_temp).unwrap();

    fs::create_dir_all(candidate.join("src")).unwrap();
    fs::create_dir_all(candidate.join("tests")).unwrap();
    fs::write(candidate.join(".gitignore"), "/target/\n").unwrap();
    fs::write(
        candidate.join("Cargo.toml"),
        "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    let config = candidate.join("witdiff.toml");
    fs::write(&config, "[gate]\nfail_on_no_changed_tests = false\n").unwrap();
    let source = candidate.join("src/lib.rs");
    let test = candidate.join("tests/regression.rs");
    fs::write(&source, "pub fn twice(n: u32) -> u32 { n + 1 }\n").unwrap();
    fs::write(
        candidate.join("tests/stable.rs"),
        "#[test] fn stable() { assert_eq!(consumer::twice(1), 2); }\n",
    )
    .unwrap();
    let cargo_lock = Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(&candidate)
        .output()
        .unwrap();
    assert!(cargo_lock.status.success(), "{cargo_lock:?}");
    git(&candidate, &["init", "-q"]);
    git(&candidate, &["add", "."]);
    git(&candidate, &["commit", "-qm", "base"]);
    git(
        &candidate,
        &["update-ref", "refs/remotes/origin/release/current", "HEAD"],
    );
    fs::write(&source, "pub fn twice(n: u32) -> u32 { n * 2 }\n").unwrap();

    let run_script = |name: &str| {
        step(workflow, name)
            .split_once("\n        run: |\n")
            .expect("workflow step must have a script")
            .1
            .lines()
            .map(|line| line.strip_prefix("          ").unwrap_or(line))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let script = run_script("Verify");
    let gate = run_script("Enforce the verdict");
    let run = |base: &str,
               trusted: bool,
               require_tests: bool,
               expected_exit: &str,
               expected_status: Option<&str>| {
        let output_file = runner_temp.join("step-outputs");
        let output = Command::new("bash")
            .args(["-eo", "pipefail", "-c", &script])
            .env("GITHUB_WORKSPACE", &workspace)
            .env("GITHUB_OUTPUT", &output_file)
            .env("RUNNER_TEMP", &runner_temp)
            .env("WITDIFF_BASE_REF", base)
            .env("WITDIFF_STRICT", "true")
            .env("WITDIFF_TRUSTED_POLICY", trusted.to_string())
            .env(
                "WITDIFF_FAIL_ON_NO_CHANGED_TESTS",
                require_tests.to_string(),
            )
            .env("CARGO_NET_OFFLINE", "true")
            .env_remove("CARGO_TARGET_DIR")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "verify step should produce explicit outputs even for a failing verdict: {:?}",
            output
        );

        let step_output = fs::read_to_string(&output_file).unwrap();
        fs::remove_file(&output_file).unwrap();
        let outputs: BTreeMap<_, _> = step_output
            .lines()
            .map(|line| line.split_once('=').unwrap())
            .collect();
        assert_eq!(outputs["exit_code"], expected_exit, "log: {output:?}");
        let log = fs::read_to_string(outputs["output_path"]).unwrap();
        assert!(!log.is_empty());

        let receipt = Path::new(outputs["receipt_path"]);
        assert!(receipt.starts_with(&runner_temp));
        assert!(!receipt.starts_with(&candidate));
        if let Some(expected_status) = expected_status {
            let value: serde_json::Value = serde_json::from_slice(&fs::read(receipt).unwrap())
                .expect("artifact must be a valid WitDiff receipt");
            assert_eq!(value["status"], expected_status);
            assert_eq!(value["trusted_policy"].is_object(), trusted);
        } else {
            assert!(
                !receipt.exists(),
                "a tool error must not reuse an old receipt"
            );
        }

        let enforced = Command::new("bash")
            .args(["-eo", "pipefail", "-c", &gate])
            .env("code", outputs["exit_code"])
            .output()
            .unwrap();
        assert_eq!(enforced.status.success(), expected_exit == "0");
        let message = String::from_utf8_lossy(&enforced.stdout);
        if expected_exit == "2" {
            assert!(message.contains("verification did not pass"), "{message}");
        } else if expected_exit == "1" {
            assert!(message.contains("failed to run"), "{message}");
        }
    };

    fs::write(
        &test,
        "#[test] fn proof() { assert_eq!(consumer::twice(2), 4); }\n",
    )
    .unwrap();
    run("release/current", false, true, "0", Some("verified"));

    fs::write(
        &test,
        "#[test] fn proof() { assert_eq!(consumer::twice(1), 2); }\n",
    )
    .unwrap();
    run("release/current", false, true, "2", Some("not_verified"));
    run("nonexistent", false, true, "1", None);

    // Teams can revise their local test requirements in a policy/doc-only PR.
    // Trusted CI evaluates the policy already committed on the base branch.
    fs::remove_file(&test).unwrap();
    fs::write(&source, "pub fn twice(n: u32) -> u32 { n + 1 }\n").unwrap();
    fs::write(&config, "[gate]\nfail_on_no_changed_tests = true\n").unwrap();
    fs::write(candidate.join("README.md"), "# Revised test policy\n").unwrap();
    git(&candidate, &["add", "."]);
    git(
        &candidate,
        &["commit", "-qm", "Propose a stricter test policy"],
    );

    run(
        "release/current",
        false,
        false,
        "2",
        Some("no_changed_tests"),
    );
    run(
        "release/current",
        true,
        false,
        "0",
        Some("no_changed_tests"),
    );
    run("release/current", true, true, "2", Some("no_changed_tests"));
}
