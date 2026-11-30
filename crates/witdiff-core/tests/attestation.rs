//! The v2 attestation must bind every material claim, and the legacy signature
//! must keep its old meaning.

use std::fs;
use std::path::{Path, PathBuf};

use ed25519_dalek::SigningKey;
use tempfile::TempDir;
use witdiff_core::model::{Reason, Receipt};

fn seed() -> [u8; 32] {
    [7u8; 32]
}

fn keys(directory: &Path) -> (PathBuf, PathBuf) {
    let signing_key = directory.join("signing.key");
    fs::write(&signing_key, seed()).expect("write seed");
    let public_key = directory.join("verify.key");
    let public = SigningKey::from_bytes(&seed()).verifying_key().to_bytes();
    fs::write(&public_key, public).expect("write public key");
    (signing_key, public_key)
}

fn receipt() -> Receipt {
    serde_json::from_value(serde_json::json!({
        "schema_version": "witdiff.receipt.v1",
        "generated_at": "2024-01-01T00:00:00Z",
        "status": "not_verified",
        "reason": "base_also_passes",
        "repo_root": "/repo",
        "base": "HEAD~1",
        "head_commit": "abc123",
        "workspace_fingerprint_before": "aa",
        "workspace_fingerprint_after": "aa",
        "evidence_fresh": true,
        "changed_files": [],
        "changed_test_files": ["tests/a.rs"],
        "integrity_findings": [
            {"severity": "high", "path": "tests/a.rs", "line": "1",
             "rule": "removed_assertion", "message": "assertion removed"}
        ],
        "head_run": {
            "command": ["cargo", "test"], "cwd": "/repo", "success": true,
            "exit_code": 0, "duration_ms": 1, "stdout": "", "stderr": "",
            "failure_kind": null
        },
        "base_run": {
            "command": ["cargo", "test"], "cwd": "/repo/base", "success": false,
            "exit_code": 101, "duration_ms": 1, "stdout": "fail", "stderr": "",
            "failure_kind": "test_failure"
        },
        "red_green_proven": true,
        "notes": [],
        "waivers": [],
        "test_selection": "full_suite",
        "effective_test_command": ["cargo", "test"],
        "verification_digest": "digest"
    }))
    .expect("valid receipt fixture")
}

#[test]
fn v2_attestation_covers_material_claims() {
    let directory = TempDir::new().unwrap();
    let (signing_key, public_key) = keys(directory.path());
    let receipt = receipt();

    let attestation = witdiff_core::signing::attest(&receipt, &signing_key).expect("attest");
    assert!(
        witdiff_core::signing::verify_attestation(&receipt, &attestation, &public_key).unwrap(),
        "the untouched receipt must verify"
    );

    // Every one of these fields is editable under a legacy signature; the v2
    // attestation must notice each one.
    let mut reason = receipt.clone();
    reason.reason = Reason::Proven;
    assert!(
        !witdiff_core::signing::verify_attestation(&reason, &attestation, &public_key).unwrap(),
        "editing reason must invalidate the attestation"
    );

    let mut freshness = receipt.clone();
    freshness.evidence_fresh = false;
    assert!(
        !witdiff_core::signing::verify_attestation(&freshness, &attestation, &public_key).unwrap(),
        "editing evidence_fresh must invalidate the attestation"
    );

    let mut red_green = receipt.clone();
    red_green.red_green_proven = false;
    assert!(
        !witdiff_core::signing::verify_attestation(&red_green, &attestation, &public_key).unwrap(),
        "editing red_green_proven must invalidate the attestation"
    );

    let mut findings = receipt.clone();
    findings.integrity_findings.clear();
    assert!(
        !witdiff_core::signing::verify_attestation(&findings, &attestation, &public_key).unwrap(),
        "editing integrity findings must invalidate the attestation"
    );

    let mut command = receipt.clone();
    command.effective_test_command = Some(vec!["cargo".into(), "test".into(), "--release".into()]);
    assert!(
        !witdiff_core::signing::verify_attestation(&command, &attestation, &public_key).unwrap(),
        "editing the effective command must invalidate the attestation"
    );
}

#[test]
fn legacy_signature_still_verifies_and_covers_status() {
    let directory = TempDir::new().unwrap();
    let (signing_key, public_key) = keys(directory.path());
    let mut receipt = receipt();
    let signature = witdiff_core::signing::sign_digest(
        receipt.status.as_str(),
        receipt.verification_digest.as_deref().unwrap(),
        &signing_key,
    )
    .expect("sign");
    receipt.signature = Some(signature.clone());

    assert!(
        witdiff_core::signing::verify_signature(
            receipt.status.as_str(),
            receipt.verification_digest.as_deref().unwrap(),
            &signature,
            &public_key,
        )
        .unwrap(),
        "a legacy signature must still verify"
    );
    assert!(
        !witdiff_core::signing::verify_signature(
            "verified",
            receipt.verification_digest.as_deref().unwrap(),
            &signature,
            &public_key,
        )
        .unwrap(),
        "the legacy signature covers the status, so a different status must fail"
    );

    // And the reason is explicitly outside the legacy guarantee: editing it
    // leaves the legacy signature valid.
    let mut tampered = receipt.clone();
    tampered.reason = Reason::Proven;
    assert!(
        witdiff_core::signing::verify_signature(
            tampered.status.as_str(),
            tampered.verification_digest.as_deref().unwrap(),
            &tampered.signature.clone().unwrap(),
            &public_key,
        )
        .unwrap(),
        "the legacy signature does not cover reason; the v2 attestation is what closes this"
    );
}

#[test]
fn attestation_outcomes_distinguish_scope() {
    use witdiff_core::signing::AttestationOutcome;
    let directory = TempDir::new().unwrap();
    let (signing_key, public_key) = keys(directory.path());

    let mut legacy_only = receipt();
    legacy_only.signature = Some(
        witdiff_core::signing::sign_digest(
            legacy_only.status.as_str(),
            legacy_only.verification_digest.as_deref().unwrap(),
            &signing_key,
        )
        .unwrap(),
    );
    assert_eq!(
        witdiff_core::signing::verify_receipt_signatures(&legacy_only, &public_key).unwrap(),
        AttestationOutcome::LegacyOnly { valid: true }
    );

    let mut attested = legacy_only.clone();
    attested.attestation = Some(witdiff_core::signing::attest(&attested, &signing_key).unwrap());
    assert_eq!(
        witdiff_core::signing::verify_receipt_signatures(&attested, &public_key).unwrap(),
        AttestationOutcome::Attested { valid: true }
    );

    // Attest the original, then edit reason: the legacy signature still covers
    // status+digest, but the attestation does not cover the edited receipt.
    let mut disagreement = receipt();
    disagreement.signature = Some(
        witdiff_core::signing::sign_digest(
            disagreement.status.as_str(),
            disagreement.verification_digest.as_deref().unwrap(),
            &signing_key,
        )
        .unwrap(),
    );
    disagreement.attestation =
        Some(witdiff_core::signing::attest(&disagreement, &signing_key).unwrap());
    disagreement.reason = Reason::Proven;
    assert_eq!(
        witdiff_core::signing::verify_receipt_signatures(&disagreement, &public_key).unwrap(),
        AttestationOutcome::Disagreement {
            legacy: true,
            attestation: false
        }
    );
}
