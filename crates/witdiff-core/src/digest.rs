//! A content digest over the material facts of a verification.
//!
//! See ADR-0015. This exists because a signature is only as meaningful as what
//! it covers, and the receipt as originally shaped had nothing that identified
//! the verified inputs.
//!
//! ## Why the workspace fingerprint is not enough
//!
//! [`crate::git::GitRepo::workspace_fingerprint`] hashes the diff against the
//! base revision, the working-tree status, and the contents of untracked files.
//! On a clean tree all three are empty, so the fingerprint is exactly SHA-256 of
//! the empty string. Measured: two repositories, one containing `f() -> 1` and
//! the other `f() -> 999`, produced the identical fingerprint.
//!
//! That is correct for what the fingerprint is *for* — detecting movement during
//! a run — but it cannot distinguish one clean tree from another. A signature
//! over it would attest that a run happened, not which code was verified.
//!
//! ## What this digest covers
//!
//! The inputs that determine the outcome:
//!
//! - the base and head revisions;
//! - the exact test command that ran;
//! - the content of every changed test file at the head revision;
//! - the content of the production source the base worktree received, which is
//!   what makes the base transplant reproducible.
//!
//! The digest is over *content*, not over metadata, so two checkouts of the same
//! revision in different directories produce the same digest and the same
//! revision in two directories does not.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::Config;
use crate::git::GitRepo;
use crate::model::{ChangeKind, ChangedFile};

/// The digest of one verification's inputs.
///
/// Hex-encoded, so it is stable in a receipt and comparable across machines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationDigest(String);

impl VerificationDigest {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Build a digest from already-collected material.
    ///
    /// Exposed for tests, which need to construct a digest without a repository.
    pub fn from_parts(parts: &DigestParts) -> Self {
        let mut hasher = Sha256::new();
        // A domain separator, so this digest can never collide with a
        // fingerprint or any other hash WitDiff computes.
        hasher.update(b"witdiff.verification-digest.v1\0");
        hasher.update(parts.base.as_bytes());
        hasher.update(b"\0");
        hasher.update(parts.head_commit.as_bytes());
        hasher.update(b"\0");
        for argument in &parts.test_command {
            hasher.update(argument.as_bytes());
            hasher.update(b"\0");
        }
        // Sorted, so the digest does not depend on iteration order.
        for (path, content_digest) in &parts.inputs {
            hasher.update(path.as_bytes());
            hasher.update(b"\0");
            hasher.update(content_digest.as_bytes());
            hasher.update(b"\0");
        }
        Self(hex::encode(hasher.finalize()))
    }
}

/// The material a [`VerificationDigest`] covers.
#[derive(Debug, Clone, Default)]
pub struct DigestParts {
    pub base: String,
    pub head_commit: String,
    pub test_command: Vec<String>,
    /// Repository-relative path to a digest of that path's content.
    pub inputs: BTreeMap<String, String>,
}

/// Hash one piece of content.
fn content_digest(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    hex::encode(hasher.finalize())
}

/// Collect the digest inputs for a verification.
///
/// `test_paths` are the changed test files, read from the working tree because
/// that is the revision being verified. `production_paths` are read from the
/// base revision, because those are what the base worktree received.
pub fn collect(
    repo: &GitRepo,
    base: &str,
    head_commit: &str,
    test_command: &[String],
    test_paths: &[String],
    production_paths: &[String],
) -> Result<VerificationDigest> {
    let mut parts = DigestParts {
        base: base.to_owned(),
        head_commit: head_commit.to_owned(),
        test_command: test_command.to_vec(),
        inputs: BTreeMap::new(),
    };

    for path in test_paths {
        // The head revision is the working tree: the change under verification
        // is normally uncommitted.
        if let Some(source) = repo.worktree_source(path)? {
            parts
                .inputs
                .insert(format!("head:{path}"), content_digest(&source));
        }
    }

    for path in production_paths {
        // Production source comes from the base revision, since that is what
        // the base worktree was given and therefore what the proof rests on.
        if let Some(source) = repo.show_file_at(base, path)? {
            parts
                .inputs
                .insert(format!("base:{path}"), content_digest(&source));
        }
    }

    Ok(VerificationDigest::from_parts(&parts))
}

/// Whether a path is inside a directory that should not contribute to a digest.
///
/// Build output changes for reasons unrelated to the change and would make the
/// digest unstable between runs on the same source.
pub fn is_ignorable(path: &Path) -> bool {
    const IGNORED: [&str; 6] = [
        "target",
        "node_modules",
        ".venv",
        "__pycache__",
        ".git",
        ".witdiff",
    ];
    path.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(|name| IGNORED.contains(&name))
    })
}

/// Domain separator for the strong input manifest digest.
///
/// Distinct from the legacy `witdiff.verification-digest.v1` so the two can
/// never be confused, and so a signature over one cannot be replayed as the
/// other.
pub const MANIFEST_DOMAIN: &[u8] = b"witdiff.verification-inputs.v1\0";

/// Whether a manifested input is present or absent at the revision it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryState {
    Present,
    Deleted,
}

/// One content-bound input of a verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEntry {
    /// Namespaced path, e.g. `head:src/lib.rs` or `base:src/lib.rs`.
    pub key: String,
    pub state: EntryState,
    /// Git-style mode (`0o100644`, `0o100755`, `0o120000`), or `0` when absent.
    pub mode: u32,
    pub size: u64,
    /// SHA-256 of the exact bytes; empty when `state` is `Deleted`.
    pub content_digest: String,
}

/// The material facts that identify a verification's inputs.
///
/// Unlike the legacy `verification_digest`, this covers the **working-tree
/// production content that was actually verified**, not the base revision, and
/// represents added, untracked, deleted, binary and symlinked inputs. Inline
/// `#[cfg(test)]` edits are covered because the production file that contains
/// them is itself a changed working-tree path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationInputManifest {
    /// The base resolved to an immutable commit.
    pub base_sha: String,
    /// The base as named, for display only. Not hashed.
    pub base_ref: String,
    pub head_sha: String,
    pub test_command: Vec<String>,
    /// `full_suite` or `targeted`.
    pub test_selection: String,
    /// Digest of the outcome-affecting configuration.
    pub config_digest: String,
    /// Sorted by `key`.
    pub entries: Vec<ManifestEntry>,
}

impl VerificationInputManifest {
    /// Deterministic, unambiguous serialization.
    ///
    /// Every field and vector element is length-prefixed, so no two distinct
    /// inputs can concatenate to the same bytes even if a separator is missing.
    pub fn encode(&self) -> Vec<u8> {
        let mut buffer = Vec::new();
        buffer.extend_from_slice(MANIFEST_DOMAIN);
        for text in [
            &self.base_sha,
            &self.base_ref,
            &self.head_sha,
            &self.test_selection,
            &self.config_digest,
        ] {
            put_field(&mut buffer, text.as_bytes());
        }
        put_u64(&mut buffer, self.test_command.len() as u64);
        for argument in &self.test_command {
            put_field(&mut buffer, argument.as_bytes());
        }
        put_u64(&mut buffer, self.entries.len() as u64);
        for entry in &self.entries {
            put_field(&mut buffer, entry.key.as_bytes());
            buffer.push(match entry.state {
                EntryState::Present => 0,
                EntryState::Deleted => 1,
            });
            put_u32(&mut buffer, entry.mode);
            put_u64(&mut buffer, entry.size);
            put_field(&mut buffer, entry.content_digest.as_bytes());
        }
        buffer
    }
}

fn put_field(buffer: &mut Vec<u8>, bytes: &[u8]) {
    put_u64(buffer, bytes.len() as u64);
    buffer.extend_from_slice(bytes);
}

fn put_u64(buffer: &mut Vec<u8>, value: u64) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

fn put_u32(buffer: &mut Vec<u8>, value: u32) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

/// The strong identity of a verification's inputs.
pub fn manifest_digest(manifest: &VerificationInputManifest) -> String {
    hex::encode(Sha256::digest(manifest.encode()))
}

fn content_digest_bytes(content: &[u8]) -> String {
    hex::encode(Sha256::digest(content))
}

/// Hash the outcome-affecting configuration.
///
/// The base *name* and the signing key location are deliberately excluded: the
/// base commit is already in the manifest, and a key path is not an input to the
/// experiment. Everything that can change what runs or how a finding is weighted
/// is included, so editing `witdiff.toml` cannot silently change the verdict
/// under a fixed identity.
fn config_digest(config: &Config) -> String {
    let mut sanitized = config.clone();
    sanitized.verification.base = None;
    sanitized.verification.signing_key = None;
    let bytes = serde_json::to_vec(&sanitized).unwrap_or_default();
    content_digest_bytes(&bytes)
}

/// Collect the strong input manifest for a verification.
///
/// Reads every changed path from the working tree by raw bytes (so binary and
/// non-UTF-8 content is represented), records deletions and renames, records the
/// base production the transplant leaves behind, and binds the effective command,
/// selection mode and configuration.
#[allow(clippy::too_many_arguments)]
pub fn collect_manifest(
    repo: &GitRepo,
    base_sha: &str,
    base_ref: &str,
    head_sha: &str,
    test_command: &[String],
    test_selection: &str,
    config: &Config,
    changed_files: &[ChangedFile],
) -> Result<VerificationInputManifest> {
    let mut entries: BTreeMap<String, ManifestEntry> = BTreeMap::new();

    for file in changed_files {
        let key = format!("head:{}", file.path);
        if matches!(file.kind, ChangeKind::Deleted) {
            entries.insert(
                key.clone(),
                ManifestEntry {
                    key,
                    state: EntryState::Deleted,
                    mode: 0,
                    size: 0,
                    content_digest: String::new(),
                },
            );
        } else {
            // A symlink is identified by its target, not the target's content:
            // repointing it is a different input even when the bytes it resolves
            // to are unchanged.
            let bytes = match repo.symlink_target(&file.path)? {
                Some(target) => Some(target),
                None => repo.worktree_bytes(&file.path)?,
            };
            let mode = repo.entry_mode(&file.path)?;
            let entry = match bytes {
                Some(bytes) => ManifestEntry {
                    key: key.clone(),
                    state: EntryState::Present,
                    mode,
                    size: bytes.len() as u64,
                    content_digest: content_digest_bytes(&bytes),
                },
                None => ManifestEntry {
                    key: key.clone(),
                    state: EntryState::Deleted,
                    mode: 0,
                    size: 0,
                    content_digest: String::new(),
                },
            };
            entries.insert(key, entry);
        }

        // A rename also removes the source path at head. Record it so the
        // identity changes if the source is unexpectedly still present.
        if let Some(previous) = &file.previous_path {
            let previous_key = format!("head:{previous}");
            entries
                .entry(previous_key.clone())
                .or_insert(ManifestEntry {
                    key: previous_key,
                    state: EntryState::Deleted,
                    mode: 0,
                    size: 0,
                    content_digest: String::new(),
                });
        }

        // The base production content the base experiment runs against.
        if !file.is_test && !matches!(file.kind, ChangeKind::Deleted) {
            if let Some(bytes) = repo.show_bytes_at(base_sha, &file.path)? {
                let base_key = format!("base:{}", file.path);
                entries.insert(
                    base_key.clone(),
                    ManifestEntry {
                        key: base_key,
                        state: EntryState::Present,
                        mode: 0,
                        size: bytes.len() as u64,
                        content_digest: content_digest_bytes(&bytes),
                    },
                );
            }
        }
    }

    Ok(VerificationInputManifest {
        base_sha: base_sha.to_owned(),
        base_ref: base_ref.to_owned(),
        head_sha: head_sha.to_owned(),
        test_command: test_command.to_vec(),
        test_selection: test_selection.to_owned(),
        config_digest: config_digest(config),
        entries: entries.into_values().collect(),
    })
}

/// Rebuild a recorded manifest from the current working tree.
///
/// Freshness must be judged against the inputs a receipt actually recorded, not
/// against whatever configuration exists now. The recorded identity fields
/// (base SHA, head SHA, command, selection, config digest) are preserved; only
/// the content of the named entries is re-read. If any input changed, the
/// recomputed digest differs.
pub fn recompute_manifest(
    repo: &GitRepo,
    recorded: &VerificationInputManifest,
) -> Result<VerificationInputManifest> {
    let mut entries = Vec::with_capacity(recorded.entries.len());
    for entry in &recorded.entries {
        let (state, mode, bytes) = if let Some(path) = entry.key.strip_prefix("head:") {
            match repo.symlink_target(path)? {
                Some(target) => (EntryState::Present, repo.entry_mode(path)?, Some(target)),
                None => match repo.worktree_bytes(path)? {
                    Some(bytes) => (EntryState::Present, repo.entry_mode(path)?, Some(bytes)),
                    None => (EntryState::Deleted, 0, None),
                },
            }
        } else if let Some(path) = entry.key.strip_prefix("base:") {
            match repo.show_bytes_at(&recorded.base_sha, path)? {
                Some(bytes) => (EntryState::Present, 0, Some(bytes)),
                None => (EntryState::Deleted, 0, None),
            }
        } else {
            // An unknown namespace cannot be re-read; preserve it so the digest
            // still differs if it was tampered with.
            entries.push(entry.clone());
            continue;
        };
        entries.push(ManifestEntry {
            key: entry.key.clone(),
            state,
            mode,
            size: bytes.as_ref().map_or(0, |bytes| bytes.len() as u64),
            content_digest: bytes
                .as_deref()
                .map(content_digest_bytes)
                .unwrap_or_default(),
        });
    }

    Ok(VerificationInputManifest {
        base_sha: recorded.base_sha.clone(),
        base_ref: recorded.base_ref.clone(),
        head_sha: recorded.head_sha.clone(),
        test_command: recorded.test_command.clone(),
        test_selection: recorded.test_selection.clone(),
        config_digest: recorded.config_digest.clone(),
        entries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts() -> DigestParts {
        let mut inputs = BTreeMap::new();
        inputs.insert(
            "head:tests/a.rs".to_owned(),
            content_digest("assert_eq!(x, 1);"),
        );
        DigestParts {
            base: "origin/main".to_owned(),
            head_commit: "abc123".to_owned(),
            test_command: vec!["cargo".to_owned(), "test".to_owned()],
            inputs,
        }
    }

    #[test]
    fn the_same_inputs_produce_the_same_digest() {
        assert_eq!(
            VerificationDigest::from_parts(&parts()),
            VerificationDigest::from_parts(&parts())
        );
    }

    /// The property the whole design rests on: different code must produce a
    /// different digest, or a signature would be replayable across revisions.
    #[test]
    fn different_test_content_changes_the_digest() {
        let mut changed = parts();
        changed.inputs.insert(
            "head:tests/a.rs".to_owned(),
            content_digest("assert_eq!(x, 2);"),
        );
        assert_ne!(
            VerificationDigest::from_parts(&parts()),
            VerificationDigest::from_parts(&changed),
            "a different assertion must change the digest"
        );
    }

    #[test]
    fn a_different_revision_changes_the_digest() {
        let mut changed = parts();
        changed.head_commit = "def456".to_owned();
        assert_ne!(
            VerificationDigest::from_parts(&parts()),
            VerificationDigest::from_parts(&changed)
        );
    }

    /// A different command can produce a different result, so it is material.
    #[test]
    fn a_different_test_command_changes_the_digest() {
        let mut changed = parts();
        changed.test_command = vec![
            "cargo".to_owned(),
            "test".to_owned(),
            "--release".to_owned(),
        ];
        assert_ne!(
            VerificationDigest::from_parts(&parts()),
            VerificationDigest::from_parts(&changed)
        );
    }

    #[test]
    fn a_different_base_changes_the_digest() {
        let mut changed = parts();
        changed.base = "HEAD~1".to_owned();
        assert_ne!(
            VerificationDigest::from_parts(&parts()),
            VerificationDigest::from_parts(&changed)
        );
    }

    /// Adding a path changes the digest even if the existing ones are unchanged.
    #[test]
    fn an_added_input_changes_the_digest() {
        let mut changed = parts();
        changed
            .inputs
            .insert("base:src/lib.rs".to_owned(), content_digest("fn f() {}"));
        assert_ne!(
            VerificationDigest::from_parts(&parts()),
            VerificationDigest::from_parts(&changed)
        );
    }

    /// The digest is a domain-separated SHA-256, so it must not equal the hash
    /// of any single input, which is what makes it distinguishable from the
    /// workspace fingerprint.
    #[test]
    fn the_digest_is_not_a_bare_content_hash() {
        let digest = VerificationDigest::from_parts(&parts());
        assert_eq!(digest.as_str().len(), 64, "SHA-256 in hex");
        assert_ne!(digest.as_str(), content_digest(""));
        assert_ne!(digest.as_str(), content_digest("abc123"));
    }

    /// Field boundaries must be unambiguous, or two different inputs could
    /// concatenate to the same bytes.
    #[test]
    fn field_boundaries_are_unambiguous() {
        let mut left = parts();
        left.base = "ab".to_owned();
        left.head_commit = "c".to_owned();

        let mut right = parts();
        right.base = "a".to_owned();
        right.head_commit = "bc".to_owned();

        assert_ne!(
            VerificationDigest::from_parts(&left),
            VerificationDigest::from_parts(&right),
            "without separators, `ab`+`c` and `a`+`bc` would collide"
        );
    }

    #[test]
    fn build_output_is_ignorable() {
        assert!(is_ignorable(Path::new("target/debug/x")));
        assert!(is_ignorable(Path::new("node_modules/a/index.js")));
        assert!(is_ignorable(Path::new(".witdiff/receipt.json")));
        assert!(!is_ignorable(Path::new("src/lib.rs")));
        assert!(!is_ignorable(Path::new("tests/a.rs")));
        // A name that merely contains an ignored one must not match.
        assert!(!is_ignorable(Path::new("src/targeting.rs")));
    }
}
