//! Receipts must not contradict themselves, and freshness must prefer the
//! strong input identity.

use witdiff_core::model::{validate_receipt, ReceiptFreshness, ValidationMode};

fn fixture() -> serde_json::Value {
    serde_json::json!({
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
        "integrity_findings": [],
        "head_run": {
            "command": ["cargo", "test"], "cwd": "/repo", "success": true,
            "exit_code": 0, "duration_ms": 1, "stdout": "", "stderr": "",
            "failure_kind": null
        },
        "base_control_run": null,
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
    })
}

fn parse(value: serde_json::Value) -> witdiff_core::Receipt {
    serde_json::from_value(value).expect("fixture must parse")
}

fn codes(result: Result<(), Vec<witdiff_core::model::InvariantViolation>>) -> Vec<&'static str> {
    result
        .expect_err("expected a violation")
        .into_iter()
        .map(|violation| violation.code)
        .collect()
}

#[test]
fn a_valid_verified_receipt_passes_fresh_validation() {
    let mut value = fixture();
    value["status"] = "verified".into();
    value["reason"] = "proven".into();
    value["red_green_proven"] = true.into();
    value["evidence_fresh"] = true.into();
    assert_eq!(
        validate_receipt(&parse(value), ValidationMode::Fresh),
        Ok(())
    );
}

#[test]
fn verified_without_proof_is_rejected() {
    let mut value = fixture();
    value["status"] = "verified".into();
    value["reason"] = "proven".into();
    value["red_green_proven"] = false.into();
    value["base_run"] = serde_json::Value::Null;
    let violations = codes(validate_receipt(&parse(value), ValidationMode::Fresh));
    assert!(
        violations.contains(&"verified_without_red_green"),
        "got {violations:?}"
    );
}

#[test]
fn verified_with_stale_evidence_is_rejected() {
    let mut value = fixture();
    value["status"] = "verified".into();
    value["reason"] = "proven".into();
    value["evidence_fresh"] = false.into();
    let violations = codes(validate_receipt(&parse(value), ValidationMode::Fresh));
    assert!(
        violations.contains(&"verified_with_stale_evidence"),
        "got {violations:?}"
    );
}

/// A raw red/green observation survives on a not_verified receipt: the status,
/// not the flag, is the proof.
#[test]
fn not_verified_with_red_green_observation_is_legal() {
    let mut value = fixture();
    value["status"] = "not_verified".into();
    value["reason"] = "stale_evidence".into();
    value["red_green_proven"] = true.into();
    value["evidence_fresh"] = false.into();
    assert_eq!(
        validate_receipt(&parse(value), ValidationMode::Fresh),
        Ok(())
    );
}

#[test]
fn not_verified_cannot_claim_proof_reason() {
    let mut value = fixture();
    value["status"] = "not_verified".into();
    value["reason"] = "proven".into();
    let violations = codes(validate_receipt(&parse(value), ValidationMode::Fresh));
    assert!(
        violations.contains(&"not_verified_claims_proof"),
        "got {violations:?}"
    );
}

/// A receipt written before `reason` existed must still load.
#[test]
fn loaded_mode_tolerates_legacy_unrecorded_receipts() {
    let mut value = fixture();
    value["status"] = "verified".into();
    value["reason"] = "unrecorded".into();
    value["red_green_proven"] = false.into();
    value["base_run"] = serde_json::Value::Null;
    assert_eq!(
        validate_receipt(&parse(value), ValidationMode::Loaded),
        Ok(())
    );
}

#[test]
fn inputs_digest_without_manifest_is_rejected() {
    let mut value = fixture();
    value["inputs_digest"] = "inputs".into();
    let violations = codes(validate_receipt(&parse(value), ValidationMode::Loaded));
    assert!(
        violations.contains(&"inputs_digest_without_manifest"),
        "got {violations:?}"
    );
}

/// Freshness prefers the strong input identity, so a *legacy* digest mismatch
/// (the targeted-selection false-stale bug) does not mark a receipt stale when
/// the recorded manifest still matches.
#[test]
fn freshness_prefers_the_strong_input_identity() {
    let mut value = fixture();
    value["inputs_digest"] = "inputs-one".into();
    let receipt = parse(value);

    let fresh = receipt.freshness_with_inputs(
        "abc123",
        "aa",
        Some("legacy-does-not-match"),
        Some("inputs-one"),
    );
    assert!(
        matches!(fresh, ReceiptFreshness::Current),
        "the strong identity matched, so the receipt is current: {fresh:?}"
    );

    let stale = receipt.freshness_with_inputs(
        "abc123",
        "aa",
        Some("legacy-does-not-match"),
        Some("inputs-two"),
    );
    assert!(
        matches!(stale, ReceiptFreshness::Stale { .. }),
        "a different strong identity is stale: {stale:?}"
    );
}
