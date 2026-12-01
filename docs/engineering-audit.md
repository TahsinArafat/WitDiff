# Engineering audit — Milestone A

Status: living document. Baseline recorded before any production change.
Scope of this pass: Milestone A (trustworthy evidence foundations). Milestones B–F are
tracked in `docs/roadmap.md` and are **not** claimed done here.

## 1. Baseline (executed, not inferred)

Repository `TahsinArafat/WitDiff`, branch `main`, HEAD
`9ec9d43d88efd95bdaa031b651b548b42a778780`, version `1.0.0-alpha.5`.
Workspace `rust-version = "1.88"`; pinned toolchain `1.90.0`; local `rustc 1.90.0`.
Docker 29.9.2 available. The working tree carried pre-existing WIP (TypeScript
parser changes, ADR-0027/0028); it was preserved untouched.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass (exit 0) |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | pass (exit 0) |
| `cargo test --workspace --all-features` | **478 passed, 0 failed, 138 ignored** |
| `cargo test --workspace --all-features -- --ignored --test-threads=1` | **138 passed, 0 failed** |
| `cargo build --workspace --release` | pass |

All 138 end-to-end (`#[ignore]`) tests passed locally because every gated toolchain
is installed: pytest, Go, JDK/JUnit, Ruby/RSpec, Node, PHP/PHPUnit, Docker,
`cargo-llvm-cov`. CI still lacks a PHP job and a sandbox job (see deferred D-9, D-10).

## 2. Prioritized findings

Severity reflects impact on the core invariant: *a verified receipt must describe
the exact inputs that were executed, and a signature must authenticate the claims
it appears to authenticate.*

### Fixed in this pass

| ID | Sev | Module / function | Violated invariant | Reproduction | Fix | Regression test |
| --- | --- | --- | --- | --- | --- | --- |
| A-1 | P0 | `digest::collect`, `verify_repository` | Evidence must bind the executed inputs | Same HEAD, change an uncommitted production file; digest unchanged | Input manifest hashes working-tree production | `manifest_digest::same_head_different_uncommitted_production_differs` |
| A-2 | P0 | `digest::collect` | Added/deleted/inline/binary inputs must be identified | Add untracked production module / delete file / edit inline test; digest unchanged | Manifest records present/deleted/mode/size/content for every changed path incl. inline bytes | `manifest_digest::{untracked_added_deleted_production_differs,inline_test_body_differs,binary_and_mode_inputs_differ}` |
| A-3 | P0 | `git::choose_base` | Mutable refs must be resolved to commits | Move `origin/main` between runs; identity unchanged | Resolve base to SHA; store `base_commit` | `manifest_digest::base_ref_advance_changes_identity` |
| A-4 | P0 | `signing` | A signature must bind the claims it purports to authenticate | Edit `reason`/`red_green_proven`/`evidence_fresh`; legacy signature still verifies | Additive `witdiff.attestation.v2` over all material claims; legacy kept | `attestation::*` |
| A-5 | P0 | `verify_repository` ordering | A valid signature must never describe a different status from the persisted receipt | Touch a source file during a signed run | Finalize verdict/freshness before signing | `finalization::file_modified_during_finalization_is_signed_consistently` |
| A-6 | P1 | `model` (absent) | Receipts must be internally consistent | Hand-craft `verified` without proof; parse accepted | `validate_receipt` with an invariant table | `consistency::*` |
| A-7 | P1 | `witdiff receipt` freshness | Freshness must use recorded inputs, not current config | Targeted receipt re-checked after config change reports stale | Recompute from recorded manifest/effective command | `receipt_freshness::targeted_receipt_not_stale_after_config_change` |
| A-8 | P1 | CLI / `signing` | A signature claim must be checkable | No command verifies a signature | `witdiff receipt --verify-signature --public-key` | `attestation::legacy_and_v2_verification_outcomes` |
| A-9 | P1 | `provenance` | Recorded history must be atomically persisted and visible | Crash/concurrent append; JSON path hides broken chain | Atomic temp+rename append; surface `provenance_intact` | `provenance_atomic::*` |
| A-10 | P0 | `Sandbox::from_config` | Sandbox must never silently run on the host | `sandbox_image = ""` ran on host | Configured-but-empty is an error | `sandbox_fail_closed::empty_image_is_refused` |
| A-11 | P1 | `git::copy_untracked_files` | Missing/refused transplant must not silently disappear | Broken-symlink/unreadable untracked test skipped, still `verified` | Return failures; mark partial transplant | `transplant_completeness::*` |

### Confirmed but deferred to later milestones

| ID | Sev | Location | Defect | Milestone |
| --- | --- | --- | --- | --- |
| D-1 | P1 | `selection`, `verify` | Targeted selection breaks pristine base control for a newly added target | B |
| D-2 | P1 | `verify::inspect_repository` | Deleted test files are dropped with no finding/note | B |
| D-3 | P1 | `verify::is_build_output` | Name-based exclusion forgives real source under `build/`, `dist/`, `vendor/` | B |
| D-4 | P1 | `runner::read_all` | Unbounded stdout/stderr accumulation before truncation | C |
| D-5 | P1 | `runner::terminate` | Only the direct PID is killed; grandchildren can keep pipes open past timeout | C |
| D-6 | P1 | `framework`, `verify` | No structured reports; no zero-test detection; no test attribution | C |
| D-7 | P1 | `run` | Flake handling is failure-only (no symmetric mode) | C |
| D-8 | P0 | `config::Config::load` | No trusted-policy mode; candidate owns config/policy/gate/base | B |
| D-9 | P1 | `.github/workflows` | No PHP job, no sandbox job, no macOS/Windows test jobs | D |
| D-10 | P1 | — | No adversarial benchmark corpus | D |
| D-11 | P1 | `coverage`, language parsers | Coverage and parser helpers execute on the host, not in the sandbox | B |
| D-12 | P2 | `mutation` | Mutation is Rust-only | E |

### Fixed in the Milestone D pass

| ID | Sev | Module / function | Violated invariant | Reproduction | Fix | Regression test |
| --- | --- | --- | --- | --- | --- | --- |
| D-10 | P1 | — | A verdict an agent cannot check is a verdict it cannot trust | No executable answer to "does WitDiff reach the verdict a change deserves?" | Adversarial corpus, `benchmark/corpus/`, data-driven with ground-truth verdicts; a case that cannot run is `skipped`, never `passed`; a miss fails | `adversarial_benchmark::corpus_cases_reach_their_ground_truth` (12 cases) |
| D-9 | P1 | `.github/workflows/ci.yml` | A green run that exercised nothing is not evidence | `php_analysis` is plain `#[test]`; `--ignored` selected 0 tests and the step reported `0 passed` | Dedicated `php` job (PHP 8.3 + real PHPUnit 10.5) running `php_analysis` without `--ignored`; `sandbox` job pulling `alpine:3.19`; `cross-platform` matrix on macOS and Windows | CI job definitions; PHP job verified locally (22 tests) |
| — | P1 | `rustanalysis::weakening_findings` | A finding must describe one edit | `assert_eq!(x, 5)` → `assert!(x != 6)` reported both `weakened_assertion` and `removed_assertion`; a policy waiving only the former still had its gate blocked | Both passes work from one pairing: the weakening pass returns the base assertions it consumed as rewrites, and the removal pass skips those | `rustanalysis::tests::{a_weakened_assertion_is_not_also_reported_as_removed, an_unrelated_predicate_does_not_excuse_a_removed_assertion}` |

## 3. Invariant table (receipt consistency)

| status | required | forbidden |
| --- | --- | --- |
| `verified` | `red_green_proven`, `evidence_fresh`, `reason=proven`, head success, `base_run` failed `TestFailure`, effective command present | stale evidence, `base_run` success |
| `verified_with_warnings` | same proof + `reason=proven_with_integrity_warnings`, non-empty findings | stale evidence |
| `not_verified` | `reason` not a proven token | `reason` in {`proven`,`proven_with_integrity_warnings`} |
| `no_changed_tests` | empty `changed_test_files`, `red_green_proven=false` | any proof claim |
| `head_failed` | head run failed, no `base_run`, `red_green_proven=false` | a base experiment |
| `base_incompatible` | `reason=test_did_not_compile_on_base`, `base_run` failed `CompileError` | `red_green_proven` |

`red_green_proven` is a *raw observation* and may be true on `not_verified`
(stale/unstable/blocked/partial). It is a proof only when the status says so.
`Loaded` validation tolerates pre-existing receipts (`reason=unrecorded`, missing
optional fields) and checks only self-consistency.

## 4. Post-change verification (this pass)

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | pass |
| `cargo test --workspace --all-features` | **505 passed, 0 failed, 138 ignored** (478 baseline + 27 new) |
| `cargo test --workspace --all-features -- --ignored --test-threads=1` | **138 passed, 0 failed** |
| `cargo build --workspace --release` | pass |
| `cargo run -p witdiff -- inspect --base HEAD~1` | pass |
| `cargo run -p witdiff -- verify --base HEAD~1` | exit 2, `base_incompatible` (expected: new tests reference new APIs) |

New regression tests: `manifest_digest.rs` (10), `attestation.rs` (3),
`consistency.rs` (8), `finalization.rs` (1), `transplant_completeness.rs` (2),
`provenance_atomic.rs` (2), `crates/witdiff-cli/tests/receipt_freshness.rs` (1).

## 5. Residual risk

- The input manifest is content-bound but not externally anchored; a local
  attacker who can rewrite receipt, chain and key material is out of scope, as
  documented in `docs/threat-model.md`.
- Sandbox is opt-in and Docker-based. A full verification now runs end to end in
  a pinned container (`tests/sandbox_end_to_end.rs`); coverage and the
  language-parser helpers are sandboxed too. Containers are not a proof of
  safety for arbitrary hostile code, and the image must carry the toolchain.
- Legacy receipts carry only the legacy status+digest signature; the stronger
  guarantee requires the v2 attestation and is reported as such.
- Configuration is candidate-controlled by default; `--trusted-policy`
  (ADR-0030) derives security settings from the base revision and is opt-in.

## 6. Milestone B progress

- [x] trusted-policy mode (ADR-0030), with candidate relaxation reporting
- [x] full verification inside a pinned sandbox image, no container leak
- [x] coverage runs inside the sandbox when configured
- [x] language-parser helpers run inside the sandbox when configured
- [x] independent experiment state for control vs base+tests
- [x] Git/filesystem boundaries: deleted tests reported/blocking, writes
      contained to the worktree
- [ ] experiment isolation for the head run (still the developer's workspace)

## 7. Milestone C progress

- [x] zero-test detection (HEAD and base control)
- [x] bounded output collection
- [x] process-group cleanup on timeout
- [x] structured reports (JUnit, pytest, Jest/Vitest, Go, libtest, RSpec)
- [x] symmetric flake mode with attempt-level evidence

## 8. Milestone D progress

- [x] adversarial benchmark corpus with ground-truth verdicts
      (`benchmark/corpus/`, `docs/benchmark.md`), 17 cases across Rust and
      Python, run in CI on Linux, macOS and Windows
- [x] CI matrix: a PHP job, a sandbox job, and macOS/Windows test jobs
- [x] one defect found and fixed by the corpus (duplicate
      `weakened_assertion` / `removed_assertion`)

### Milestone D/E additions, and what was measured

- `mock_substitution` (ADR-0031) — the last PG-201 integrity rule, in the shared
  engine, with the decision shared so the Rust analyzer cannot drift.
- `unnarrowable_reason` (ADR-0032) — a narrowing refusal names the framework
  that has no strategy rather than calling the command "not a cargo invocation".
- Python mutation (ADR-0033) — the operators run through the project's own
  interpreter; the shared side still owns "production code only".

Everything below was executed locally on macOS before release, not inferred:

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | pass |
| `cargo clippy --workspace --all-targets --all-features -- -D warnings` | pass |
| `cargo test --workspace --all-features` | **545 passed, 0 failed** |
| `cargo test --workspace --all-features -- --ignored --test-threads=1` | **140 passed, 0 failed** |
| Adversarial benchmark corpus | **17/17**, 0 skipped |
| PHP job commands (`php_analysis`, `verify_languages_end_to_end php`) | 22 passed, 2 passed |
| `sandbox` job commands (real Docker, `alpine:3.19`) | 1 passed, no skip message, no container leak |
| Release signing, workflow step run verbatim with a real Ed25519 key | signs, self-verifies, and a fresh-keyring user verifies; a tampered `SHA256SUMS` fails |
| Release signing, no key: stable tag / prerelease | refuses (exit 1) / warns and publishes unsigned |
| Every workflow file parses | pass |

Still not verified, stated rather than implied:

- The `windows-latest` leg of `cross-platform` could not be executed locally.
  The macOS leg's commands (clippy, `cargo test`, the benchmark corpus) were run
  on this machine.
- The adversarial corpus is not a sample of real agent-generated pull requests,
  so it yields no detection rate. See `docs/benchmark.md`.
- `docs/keys/release.asc` is supplied by the operator. Until it is committed, the
  release job warns that it cannot verify its own signature — verified as a
  working branch, not as the shipping configuration.
