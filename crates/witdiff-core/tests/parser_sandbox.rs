//! The helper-command path used by the language analyzers must be wrapped for
//! the sandbox, and must still run on the host when no sandbox is configured.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use tempfile::TempDir;
use witdiff_core::runner::{output_with_sandbox, Sandbox};

#[test]
fn helper_commands_are_wrapped_for_the_sandbox() {
    let directory = TempDir::new().unwrap();
    let bin = directory.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    let marker = directory.path().join("docker-args.txt");

    let docker = bin.join("docker");
    fs::write(
        &docker,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" > '{}'\nexit 0\n",
            marker.display()
        ),
    )
    .unwrap();
    let mut permissions = fs::metadata(&docker).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&docker, permissions).unwrap();

    let original_path = std::env::var("PATH").unwrap_or_default();
    std::env::set_var("PATH", format!("{}:{}", bin.display(), original_path));

    let sandbox = Sandbox {
        image: "alpine:3.19".to_owned(),
        env: Vec::new(),
        network: false,
    };
    let output = output_with_sandbox(
        "python3",
        &["-c".to_owned(), "print(1)".to_owned()],
        Path::new(directory.path()),
        Some(&sandbox),
    )
    .expect("the fake docker should run");
    assert!(output.status.success());

    let recorded = fs::read_to_string(&marker).expect("the fake docker recorded its args");
    assert!(
        recorded.contains("run"),
        "must be a container run: {recorded}"
    );
    assert!(
        recorded.contains("python3"),
        "the helper program must be inside: {recorded}"
    );
    assert!(
        recorded.contains("alpine:3.19"),
        "the image must be named: {recorded}"
    );

    // With no sandbox the helper runs on the host, unchanged.
    std::env::set_var("PATH", original_path);
    let host = output_with_sandbox(
        "sh",
        &["-c".to_owned(), "printf hi".to_owned()],
        Path::new(directory.path()),
        None,
    )
    .expect("host helper should run");
    assert_eq!(String::from_utf8_lossy(&host.stdout), "hi");
}
