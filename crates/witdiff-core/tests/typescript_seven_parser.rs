//! The JavaScript analyzer against a project whose only parser is `typescript@7`.
//!
//! This is a regression test for a gap that shipped. `typescript@7` has no
//! `main` field — its `exports` map sends `.` to `lib/version.cjs` — so
//! resolving it as an absolute path into `node_modules` failed, and the
//! project was told to "install one of @babel/parser, acorn or typescript"
//! while already having typescript installed. Resolving it as a specifier
//! rooted at the project finds it, and the second half of the problem then
//! becomes visible: the root export is `{version, versionMajorMinor}` and
//! carries no `createSourceFile`, because 7 moved the compiler API to
//! `typescript/unstable/*`.
//!
//! So a resolver fix alone is not enough, and neither is a capability check
//! alone. Both are asserted here, against a real `typescript@7`.
//!
//! `#[ignore]`d because it spawns Node, matching `javascript_analysis.rs`.

use std::{fs, path::Path, process::Command};

use witdiff_core::jsanalysis::{analyze_javascript_test_change, JsToolchain};

/// Make `link` point at the directory `source`.
///
/// A symlink is what these fixtures want: resolution follows it and the
/// package's own `exports` map survives, which is the whole point. On Unix that
/// is `symlink`. On Windows a directory symlink needs a privilege the test
/// process does not hold, so the tree is copied instead — same resolution
/// semantics for `require.resolve`, no elevation required.
#[cfg(unix)]
fn link_dir(source: &Path, link: &Path) {
    if let Err(error) = std::os::unix::fs::symlink(source, link) {
        panic!("symlink {}: {error}", link.display());
    }
}

#[cfg(not(unix))]
fn link_dir(source: &Path, link: &Path) {
    fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let destination = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                copy_tree(&entry.path(), &destination)?;
            } else {
                fs::copy(entry.path(), &destination)?;
            }
        }
        Ok(())
    }
    copy_tree(source, link)
        .unwrap_or_else(|error| panic!("copy {} to {}: {error}", source.display(), link.display()));
}

/// The repository root, which is where `npm install` put the parsers.
fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("repository root")
        .to_path_buf()
}

/// A project whose *only* parser is a real `typescript@7`.
///
/// `typescript@7` is installed under an npm alias because the repository also
/// needs `typescript@5` for the analyzer's normal path, and two versions of
/// one package cannot occupy one `node_modules` entry. The alias directory is
/// symlinked in as `node_modules/typescript` so it is resolved exactly as the
/// real package would be — through the name, and so through its `exports`.
///
/// Returns `None` when `npm install` has not been run.
fn typescript_seven_project() -> Option<tempfile::TempDir> {
    let source = repo_root().join("node_modules").join("typescript-7");
    if !source.is_dir() {
        eprintln!("no typescript-7 in the repository; run `npm install`");
        return None;
    }
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("node is not on PATH");
        return None;
    }

    let dir = tempfile::TempDir::new().expect("temp dir");
    fs::write(
        dir.path().join("package.json"),
        "{ \"name\": \"ts7-fixture\", \"version\": \"1.0.0\" }\n",
    )
    .expect("write package.json");

    let modules = dir.path().join("node_modules");
    fs::create_dir_all(&modules).expect("create node_modules");
    let target = modules.join("typescript");
    // A symlink is enough: resolution follows it, and it preserves the
    // `exports` map, which is the whole point of the test. `require.resolve`
    // resolves the real path, so the aliased directory name never leaks into
    // resolution.
    link_dir(&source, &target);
    Some(dir)
}

fn toolchain_for(project: &Path) -> Option<JsToolchain> {
    JsToolchain::from_test_command(&["npm".to_owned(), "test".into()], project)
}

fn messages(findings: &[witdiff_core::IntegrityFinding]) -> Vec<String> {
    findings.iter().map(|f| f.message.clone()).collect()
}

fn rules(findings: &[witdiff_core::IntegrityFinding]) -> Vec<&str> {
    findings.iter().map(|f| f.rule.as_str()).collect()
}

/// The gap itself: a project with `typescript@7` and nothing else must be told
/// that typescript is installed but unusable, not that no parser is installed.
#[test]
#[ignore = "end-to-end: spawns Node with a real parser; run with -- --ignored"]
fn typescript_seven_is_reported_as_installed_but_unusable() {
    let Some(dir) = typescript_seven_project() else {
        return;
    };
    let Some(toolchain) = toolchain_for(dir.path()) else {
        return;
    };

    let path = dir.path().join("feature.test.ts");
    fs::write(&path, "test('t', () => { expect(compute()).toBe(1); });\n").expect("write");

    let findings = analyze_javascript_test_change("feature.test.ts", &toolchain, &path, None);
    let messages = messages(&findings);
    let joined = messages.join(" | ");

    assert!(
        rules(&findings).contains(&"test_source_unparsable"),
        "a project WitDiff cannot analyze must be reported, not silently \
         passed over; got {:?}",
        rules(&findings)
    );
    assert!(
        joined.contains("typescript is installed but"),
        "the message must name typescript as the installed-but-unusable \
         parser; got {joined}"
    );
    assert!(
        joined.contains("createSourceFile"),
        "the message must say what was missing; got {joined}"
    );
    assert!(
        !joined.contains("no JavaScript parser available"),
        "telling a project that has typescript to install typescript is the \
         exact failure this test exists to prevent; got {joined}"
    );
}

/// The file stays unanalyzed — that is invariant 7, an unsupported case is
/// never silently represented as verified — but the reason must be the missing
/// capability, not a crash inside the tool.
#[test]
#[ignore = "end-to-end: spawns Node with a real parser; run with -- --ignored"]
fn typescript_seven_does_not_reach_the_parse_step() {
    let Some(dir) = typescript_seven_project() else {
        return;
    };
    let Some(toolchain) = toolchain_for(dir.path()) else {
        return;
    };

    let path = dir.path().join("feature.test.ts");
    fs::write(&path, "test('t', () => { expect(x).toBe(1); });\n").expect("write");

    let findings = analyze_javascript_test_change("feature.test.ts", &toolchain, &path, None);
    let joined = messages(&findings).join(" | ");

    assert!(
        !joined.contains("is not a function"),
        "the unusable parser must be rejected before it is called, so the \
         tool never surfaces a TypeError as an analysis result; got {joined}"
    );
    assert!(
        !joined.contains("typescript_parse_error"),
        "the file must never be handed to a parser that cannot read it; \
         got {joined}"
    );
    assert!(
        joined.contains("typescript is installed but"),
        "the rejection must be capability-based, which requires that \
         resolution found typescript in the first place; got {joined}"
    );
}

/// A rejected parser must not poison the ones that work. `typescript@7` is
/// present and unusable while `acorn` is present and correct; the file is
/// plain JavaScript, so acorn analyzes it and no finding is reported.
#[test]
#[ignore = "end-to-end: spawns Node with a real parser; run with -- --ignored"]
fn a_rejected_typescript_does_not_block_acorn() {
    let Some(dir) = typescript_seven_project() else {
        return;
    };
    let acorn = repo_root().join("node_modules").join("acorn");
    if !acorn.is_dir() {
        eprintln!("no acorn in the repository; run `npm install`");
        return;
    }
    let modules = dir.path().join("node_modules");
    link_dir(&acorn, &modules.join("acorn"));
    let Some(toolchain) = toolchain_for(dir.path()) else {
        return;
    };

    let path = dir.path().join("feature.test.js");
    fs::write(&path, "test('t', () => { expect(x).toBe(1); });\n").expect("write");

    let findings = analyze_javascript_test_change("feature.test.js", &toolchain, &path, None);
    assert!(
        !rules(&findings).contains(&"test_source_unparsable"),
        "acorn analyzes the file even though typescript was rejected; \
         got {:?}",
        rules(&findings)
    );
}

/// The fix must not have broken the path that already worked: a project on
/// `typescript@5` still resolves and still analyzes, through the same code.
#[test]
#[ignore = "end-to-end: spawns Node with a real parser; run with -- --ignored"]
fn typescript_five_still_resolves_and_analyzes() {
    let root = repo_root();
    if !root.join("node_modules").is_dir() {
        eprintln!("no node_modules in the repository; run `npm install`");
        return;
    }
    let Some(toolchain) = toolchain_for(&root) else {
        return;
    };

    let dir = tempfile::TempDir::new().expect("temp dir");
    let path = dir.path().join("feature.test.ts");
    fs::write(&path, "test('t', () => { expect(x).toBe(1); });\n").expect("write");

    let findings = analyze_javascript_test_change("feature.test.ts", &toolchain, &path, None);
    let joined = messages(&findings).join(" | ");
    assert!(
        !joined.contains("createSourceFile"),
        "typescript 5 does provide createSourceFile and must be used; \
         got {joined}"
    );
    assert!(
        !rules(&findings).contains(&"test_source_unparsable"),
        "a project on typescript 5 must analyze normally; got {:?}",
        rules(&findings)
    );
}
