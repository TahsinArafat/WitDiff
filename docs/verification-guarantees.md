# Verification guarantees

This page states exactly what each mechanism establishes, so a reader does not
have to infer a guarantee from a field name.

WitDiff establishes that a changed test distinguishes two revisions. It does not
establish that the change is correct, and it does not find defects — the table
below is the whole claim, per status.

## What a status means

| status | established | not established |
| --- | --- | --- |
| `verified` | the changed dedicated tests were transplanted onto the base, fail there for a recognized test reason, pass here, evidence is fresh, transplant was complete, no blocking integrity finding | that the change is correct, complete, or what was asked for |
| `verified_with_warnings` | the same red/green proof, plus one or more integrity findings a human should read | that the findings are harmless |
| `not_verified` | no acceptable proof was established; `reason` says which cause | that the change is wrong (a test can be merely uninformative) |
| `no_changed_tests` | no dedicated test changed, so nothing was attempted | any proof |
| `head_failed` | the command already fails on this workspace | anything about the base |
| `base_incompatible` | the transplanted test does not compile against base | a behavioral regression |

`red_green_proven` is a **raw observation**, separate from the accepted verdict.
It may be true on a `not_verified` receipt when a policy, a stale workspace, an
unstable run, or a partial transplant prevented accepting it. The status, not the
flag, is the proof.

## Input identity

- `base_commit` is the base ref resolved to an immutable commit. A moving branch
  name cannot change what a stored receipt is about.
- `input_manifest` + `inputs_digest` bind the *content actually verified*: the
  working-tree production and test bytes (added, untracked, modified, deleted),
  inline `#[cfg(test)]` byte ranges, file modes (executable bit), symlink targets,
  binary content, the effective test command, the test-selection mode, and the
  outcome-affecting configuration.
- `verification_digest` is retained for backward compatibility with receipts
  written before the manifest existed. It is *weaker*; prefer `inputs_digest`
  when present.
- Freshness re-check (`witdiff receipt`) uses the recorded manifest and effective
  command, not the current configuration, so changing `witdiff.toml` after a run
  does not falsely mark the receipt stale.

## Signatures and attestation

| scheme | covers | verify with |
| --- | --- | --- |
| legacy `signature` (`witdiff.receipt-signature.v1`) | domain, `status`, `verification_digest` | `witdiff receipt --verify-signature --public-key <pub>` |
| `attestation` (`witdiff.attestation.v2`) | status, reason, freshness, red/green, both digests, environment, test selection, effective command, run outcomes, integrity findings, waivers | same command; reported as `attested` |

A verifier distinguishes:

- `legacy` — signature valid, but only status+digest are authenticated; reason,
  freshness, red/green flag, findings and waivers remain editable.
- `attested` — the v2 payload is valid and covers all material claims.
- `disagreement` — the present schemes do not agree; treat as untrusted.

Signing is finalized **after** the freshness check and all verdict-affecting
rules, so the signed status is always the persisted status. An unsigned receipt
is a fact, not a failure, unless `require_signature` or
`signing_failure_exit_code` says otherwise.

## Trusted-policy mode

With `--trusted-policy` (or `trusted_policy: true` over MCP), security-relevant
configuration is read from the base revision's committed `witdiff.toml`, not the
candidate's. The candidate's values are still loaded and reported, but they
cannot weaken the test command, classification, integrity policy, gate, sandbox
or signing settings. A base that resolves to `HEAD` is refused, and a missing
base config is an error. The receipt's `trusted_policy` field records the base
commit, every overridden field, and every candidate relaxation attempt. The mode
is opt-in; the guarantee is only as strong as the base branch (ADR-0030).

## What is explicitly not guaranteed

- Container isolation is opt-in, Docker-based, and not a proof of safety for
  arbitrary hostile code; coverage and parser helpers are not yet sandboxed.
- The provenance chain is locally consistent, not externally anchored or
  non-repudiable.
- Trusted-policy mode protects the policy, not the process: a candidate who
  controls the base branch controls the policy, and the candidate's code still
  runs (sandboxed only if configured).
