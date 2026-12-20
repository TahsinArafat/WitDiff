//! Wire-format test that drives the real `witdiff-mcp` binary.
//!
//! This runs as a separate process on purpose. An in-process test passes a
//! `Cursor` as the server's writer, so a child process that inherits *stdout*
//! writes to the test harness's captured stdout instead — invisible to the
//! assertion. Only a real subprocess can observe the bytes that actually reach
//! the protocol stream.
//!
//! The bug this guards against was found live: `git rev-parse --verify` prints
//! the resolved commit hash, and a git invocation using `.status()` inherits
//! stdout, so a bare hash appeared between JSON-RPC frames and desynchronized
//! the client.

use std::{
    io::Write,
    process::{Command, Stdio},
};

fn binary() -> std::path::PathBuf {
    // `CARGO_BIN_EXE_<name>` is set by cargo for integration tests of a crate
    // that defines a binary target.
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_witdiff-mcp"))
}

/// Create a committed Git repository, so ref resolution actually runs.
fn repository() -> tempfile::TempDir {
    let dir = tempfile::TempDir::new().expect("temp dir");
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "t@example.invalid"],
        vec!["config", "user.name", "Test"],
    ] {
        assert!(
            Command::new("git")
                .args(&args)
                .current_dir(dir.path())
                .status()
                .expect("git should run")
                .success(),
            "git {args:?} failed"
        );
    }
    std::fs::write(dir.path().join("README.md"), "# t\n").expect("write");
    for args in [vec!["add", "."], vec!["commit", "-qm", "base"]] {
        assert!(
            Command::new("git")
                .args(&args)
                .current_dir(dir.path())
                .status()
                .expect("git should run")
                .success(),
            "git {args:?} failed"
        );
    }
    dir
}

/// Two requests must produce exactly two lines on stdout.
#[test]
fn the_server_emits_exactly_one_frame_per_request() {
    let repo = repository();
    let mut child = Command::new(binary())
        .arg(repo.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the binary should start");

    {
        let stdin = child.stdin.as_mut().expect("stdin");
        // `witdiff_inspect` resolves the base ref, which is what leaked.
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{}}}}"#
        )
        .expect("write");
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"witdiff_inspect","arguments":{{"base":"HEAD"}}}}}}"#
        )
        .expect("write");
    }
    // Closing stdin ends the serve loop.
    drop(child.stdin.take());

    let output = child.wait_with_output().expect("the server should exit");
    let stdout = String::from_utf8(output.stdout).expect("stdout is utf-8");

    let lines: Vec<&str> = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert_eq!(
        lines.len(),
        2,
        "two requests must produce exactly two frames; stray output from an inherited \
         stdout would add more. Raw stdout was:\n{stdout}"
    );
    for line in &lines {
        let parsed: serde_json::Value = serde_json::from_str(line).unwrap_or_else(|error| {
            panic!("every line must be a complete JSON frame ({error}): {line:?}")
        });
        assert_eq!(parsed["jsonrpc"], "2.0", "got {parsed}");
    }
}

/// Use ordinary docs-only changes to distinguish the policy already in effect
/// from a proposed stricter local rule. Explicit caller flags may still tighten
/// the gate in either mode.
#[test]
fn published_mcp_tool_uses_the_effective_base_gate() {
    use serde_json::{json, Value};
    use std::fs;

    let repo = repository();
    fs::create_dir(repo.path().join("src")).unwrap();
    fs::write(repo.path().join(".gitignore"), "/target/\n").unwrap();
    fs::write(
        repo.path().join("Cargo.toml"),
        "[package]\nname = \"check_policy\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    fs::write(
        repo.path().join("src/lib.rs"),
        "#[test] fn addition() { assert_eq!(1 + 1, 2); }\n",
    )
    .unwrap();
    let lock = Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(repo.path())
        .output()
        .unwrap();
    assert!(lock.status.success(), "{lock:?}");
    let config = repo.path().join("witdiff.toml");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    fs::write(&config, "[gate]\nfail_on_no_changed_tests = false\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "Add a test and WitDiff settings"]);
    fs::write(&config, "[gate]\nfail_on_no_changed_tests = true\n").unwrap();
    fs::write(repo.path().join("README.md"), "# Revised test policy\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-qm", "Propose a stricter test policy"]);

    let mut child = Command::new(binary())
        .arg(repo.path())
        .env("CARGO_NET_OFFLINE", "true")
        .env_remove("CARGO_TARGET_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start WitDiff MCP");
    {
        let mut stdin = child.stdin.take().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
        )
        .unwrap();
        for (id, trusted, require_tests) in [(2, false, false), (3, true, false), (4, true, true)] {
            let arguments = json!({
                "base": "HEAD~1",
                "trusted_policy": trusted,
                "fail_on_no_changed_tests": require_tests,
            });
            let request = json!({
                "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": {"name": "witdiff_verify", "arguments": arguments},
            });
            writeln!(stdin, "{request}").unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let frames: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).expect("stdio contains protocol frames only"))
        .collect();
    assert_eq!(frames.len(), 4);
    let verify = frames[0]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "witdiff_verify")
        .unwrap();
    assert_eq!(
        verify["inputSchema"]["properties"]["trusted_policy"]["type"],
        "boolean"
    );

    for (frame, expected_gate, trusted) in [
        (&frames[1], "failed", false),
        (&frames[2], "nothing_to_prove", true),
        (&frames[3], "failed", true),
    ] {
        let result = &frame["result"];
        assert_eq!(result["isError"], false);
        let data = &result["structuredContent"];
        assert_eq!(data["status"], "no_changed_tests");
        assert_eq!(data["gate"], expected_gate);
        assert_eq!(data["passed"], expected_gate == "nothing_to_prove");
        assert_eq!(data["receipt"]["trusted_policy"].is_object(), trusted);
    }
}
