# ADR-0029: Content-bound input identity, v2 attestation, and finalized signing

Status: accepted

## Context

Three defects made a `verified` receipt weaker than it appeared (see
`docs/engineering-audit.md`, A-1…A-8):

1. **The digest named the wrong revision.** `digest::collect` hashed the *base*
   revision's production content, not the working-tree production that was
   actually verified. Two different uncommitted production trees under one HEAD
   therefore shared a `verification_digest`, and a signature over it could be
   replayed onto a different working tree. Added/untracked/deleted files, inline
   `#[cfg(test)]` bytes, binary content, symlinks and the executable bit were
   invisible.
2. **The base was a mutable name.** `choose_base` returned `origin/main` and the
   name was hashed and used for reads. A branch that moved mid-run could split
   the experiment across two commits.
3. **The signature covered too little, too early.** It covered only
   `status + verification_digest`. `reason`, `evidence_fresh`,
   `red_green_proven`, run outcomes, findings, waivers and the environment were
   editable while it verified. Signing also ran *before* the final freshness
   check, so a stale run persisted `not_verified` under a signature over
   `verified`.

## Decision

All additions are **additive to `witdiff.receipt.v1`**. No field changes shape,
and a receipt written before this ADR still parses and still verifies under the
legacy scheme.

### Immutable base

`GitRepo::resolve_revision` resolves any commit-ish to a SHA. Every operational
read (diff, worktree, `git show`, fingerprint) uses the SHA. The receipt keeps
`base` for display and adds `base_commit: Option<String>`.

### Input manifest and `inputs_digest`

`digest::collect_manifest` records, for every changed path:

- the working-tree bytes (added, untracked, modified, deleted), by raw bytes so
  binary and non-UTF-8 content is represented;
- the Git-style mode (executable bit) and symlink target;
- the base production content the transplant leaves behind;
- the resolved base SHA, HEAD SHA, effective command, test-selection mode and a
  digest of the outcome-affecting configuration.

Inline `#[cfg(test)]` edits are covered because the production file containing
them is itself a changed working-tree path. The manifest is serialized with
length-prefixed fields and sorted keys, and hashed under
`witdiff.verification-inputs.v1` into `inputs_digest`.

`verification_digest` is retained unchanged for old receipts. New receipts carry
both; `inputs_digest` is authoritative. Freshness recomputation
(`witdiff receipt`) rebuilds from the **recorded** manifest and effective
command, never from the current configuration, so editing `witdiff.toml` after a
run cannot falsely mark a receipt stale.

### v2 attestation

`signing::attest` produces `witdiff.attestation.v2`, an Ed25519 signature over a
canonical payload binding status, reason, freshness, red/green, both digests,
base/head, test selection, effective command, run summaries, environment,
integrity findings and waivers. The legacy `signature` is untouched.

`witdiff receipt --verify-signature --public-key <path>` reports one of:

- `legacy` — only status + digest are authenticated;
- `attested` — all material claims are authenticated;
- `disagreement` — the schemes disagree; untrusted;
- `unsigned`.

### Finalization order

The verdict, the final freshness check and all downgrades run **before** signing.
The receipt is built, signed, attested, validated and only then returned; the CLI
persists and gates that same struct. A valid signature therefore always describes
the persisted status.

### Consistency

`model::validate_receipt` enforces a documented invariant table
(`docs/engineering-audit.md` §3). `Fresh` receipts must satisfy proof
completeness; `Loaded` receipts are checked for self-consistency so legacy
receipts still load. `red_green_proven` remains a raw observation and may be true
on a `not_verified` receipt; the status is the proof.

### Fail-closed and complete

- A configured-but-empty `sandbox_image` is refused rather than silently running
  on the host (`Sandbox::validate_config`).
- `copy_untracked_files` reports paths it could not transplant; they become
  blocked tests and prevent a complete proof.
- Provenance is appended atomically (temp file + rename), and a broken chain is
  surfaced in both output modes and fails an otherwise-passing gate.

## Consequences

- A receipt now identifies the exact working-tree inputs, including uncommitted
  production, and cannot be replayed across different content.
- Legacy receipts and signatures remain valid; verifiers should prefer the
  attestation and report which guarantee holds.
- The manifest is content-bound but not externally anchored; an attacker who can
  rewrite the receipt, chain and key material is out of scope
  (`docs/threat-model.md`).
- Trusted-policy mode, sandbox end-to-end isolation and structured test evidence
  remain open (Milestones B–C).

## Verification

`tests/manifest_digest.rs`, `tests/attestation.rs`, `tests/finalization.rs`,
`tests/consistency.rs`, `tests/transplant_completeness.rs`,
`tests/provenance_atomic.rs`, and `crates/witdiff-cli/tests/receipt_freshness.rs`.