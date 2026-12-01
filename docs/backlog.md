# Agent-ready backlog

These tasks are written so multiple coding agents can pick up work without relying on prior chat history.

## P0 — compile, lint, smoke, harden

Status: complete. Covered by `crates/witdiff-core/tests/verify_end_to_end.rs`.

### PG-001: full verification integration test — DONE

**Goal:** exercise `verify_repository` end-to-end in a temporary real Git/Rust repository.

**Invariant:** `Verified` requires HEAD green, pristine BASE green, BASE+changed-tests red.

**Acceptance:**

- fixture with buggy base, fixed working tree, untracked dedicated regression test -> `Verified`;
- same test made to pass on base -> `NotVerified`;
- base intentionally broken before transplant -> `NotVerified`;
- test references new API and base fails compilation -> `BaseIncompatible`;
- high-severity integrity finding blocks `Verified` when configured.

These tests spawn real `cargo` builds and are therefore `#[ignore]`d by default so
that a plain `cargo test` stays offline-capable. Run them with:

```bash
cargo test --workspace --all-features -- --ignored --test-threads=1
```

### PG-002: guaranteed worktree cleanup — DONE

**Goal:** use an explicit RAII guard so worktrees are cleaned on every `Result` path and during future refactors.

**Acceptance:**

- patch-apply failure does not leave `git worktree list` entry;
- runner spawn failure does not leave an entry;
- `--keep-worktree` deliberately retains it and prints exact path.

Implemented as `witdiff_core::git::WorktreeGuard`. `Drop` performs best-effort
removal; `remove()` surfaces an explicit error when the caller can act on it, and
`retain()` hands the path back for `--keep-worktree`.

### PG-004: bounded execution timeout — DONE

**Goal:** a suite that never terminates must not hang WitDiff forever.

**Design:** stdout and stderr are drained on dedicated threads from the moment
the child starts, and only the waiting thread observes the deadline. The obvious
implementation — spawn, wait for exit with a deadline, then read the pipes —
deadlocks: a child that writes more than one pipe buffer (64 KiB) blocks in
`write`, and the parent will not read until the child exits. Measured
empirically: exactly 65536 bytes are delivered before the child parks forever.

**Semantics:** expiry kills the child and returns a result with
`timed_out: true` and `failure_kind: "timeout"`, not a tool error. A hung suite
is a fact about the candidate, so it is reported. `Timeout` is accepted by no
proof path, and a timed-out run is never a success.

**Acceptance:**

- a command that never terminates is killed at its deadline;
- output larger than one pipe buffer does not deadlock the reader;
- a missing program remains an explicit error, not a timeout;
- a timed-out head run yields `head_failed` and never `verified`.

### PG-003: stable human status formatting — DONE

**Goal:** replace debug enum formatting (`VerifiedWithWarnings`) with public snake/kebab strings aligned with receipt values.

Implemented as `VerificationStatus::as_str` and `Severity::as_str` plus `Display`
impls. A unit test asserts the console token is byte-identical to the serialized
receipt token, so the two audiences cannot silently diverge.

## P1 — Rust-aware tests

### PG-101: syntax-aware inline test detection

Status: not started. Detection of likely inline `#[cfg(test)]` edits is still the
line-based heuristic in `GitRepo::inline_test_hints`, which reports a file as a
hint rather than parsing it.

Use a Rust parser to identify changed functions/tests inside `#[cfg(test)]` modules without classifying unrelated production edits as test edits.

**Non-goal:** transplant yet.

### PG-102: inline test transplantation

Status: done. ADR-0010 implements span splicing: `syn` locates the
`#[cfg(test)]` module spans in the head revision and those spans replace the
corresponding base spans, so only the test module's bytes move. Any precondition
failure falls back to a reported refusal rather than a partial splice.

`git` hunk filtering was rejected on measured grounds: hunks are formed by
proximity, so an adjacent production and test edit share one hunk and cannot be
separated.

The receipt records `spliced_inline_tests` and `refused_inline_tests`, so a
reader can tell what was transplanted and why anything was not.

### PG-103: targeted cargo test adapter

Status: done in 1.0, opt-in. `witdiff_core::selection` narrows a cargo test
command to the cargo targets of the changed dedicated tests, gated on
`verification.targeted_test_selection` (default `false`).

Full-suite evidence is preserved, never silently replaced: when the command
cannot be narrowed without changing what cargo runs — notably under
`--all-targets`, which overrides `--test` — the full suite runs and a note
records why. The receipt states which variant produced the evidence via
`test_selection` and `effective_test_command`. See ADR-0008.

## P2 — test integrity

### PG-201: AST assertion-delta analyzer

Status: mostly done in 1.0. Shipped as `witdiff_core::rustanalysis`, producing
`removed_assertion`, `weakened_assertion`, `changed_expected_value`,
`removed_test`, `trivial_assertion`, `ignored_test`, `skipped_test`,
`removed_error_check`, `removed_match_arm`, `added_should_panic`,
`test_source_unparsable`, and the informational `unignored_test` /
`empty_test_body`. Every finding carries a rule ID and a line number.

`removed_error_check` shipped as a rule distinct from `removed_assertion`: a
`raise` or `flunk` inside a conditional fails the test without an assertion
macro, so deleting one is invisible to the assertion rules.

Nothing is left open from the original list. Mock substitution around changed
behavior closed in ADR-0031: a newly introduced assertion whose subject is a call
on a name the test bound to a test double reports `mock_substitution`. The
decision lives in one place (`testshape::double_subject_root`) so the Rust
analyzer — which has its own rule set — cannot drift from the languages using
`testshape`. A double used as a *dependency* is not substitution, and the corpus
pins that with `dependency-mock-is-fine`, so a widening fails the benchmark
rather than a reviewer's reading of it.

Simple bindings are resolved, so a rebound subject is no longer reported as a
removal. Resolution is narrow by design: reassignment, destructuring and
cross-test names stay unresolved and are reported rather than assumed equal.
The shared engine does the same for Python, Go and Java.

### PG-202: policy configuration

Status: done (ADR-0026). A committed `[policy]` section marks a rule
`block`/`warn`/`ignore` and waives findings for a path prefix. The constraint in
the original entry — "without changing deterministic observations" — is enforced
rather than documented: a waived finding is still computed, still reported at
its original severity, and still present in `integrity_findings`. Only its
effect on the verdict changes, and the receipt lists it in `waivers` naming the
rule, the path, the reason and whether the waiver came from a rule or a path.
Every override requires a `reason`, by the type rather than by convention, and
a policy may only make a rule *less* blocking — there is no weight that
escalates a `Warning`, because that would assign a severity the analysis never
produced.

### PG-204: distinguish a silenced test from a born-ignored one

Status: proposed (ADR-0028).

`ignored_test` fires when a test is `#[ignore]` at head and was not at base. The
implementation collapses "was not at base" into "was not ignored at base", so a
test *written* `#[ignore]`d reports as High with a message that reads as an
accusation of silencing. Nothing was silenced, because nothing previously ran.

This makes every new end-to-end test in this repository unblockable: its
convention is that Node-spawning tests are `#[ignore]`d and run by a separate
CI job. Measured while dogfooding ADR-0027 — four findings, all false, all
blocking a run whose red/green proof was already sound.

**Goal:** report `ignored_test` only when a test that ran at base no longer
runs.

**Invariant:** an agent silencing an existing test is still blocked at High.
`newly_added_ignore_is_still_reported` must keep passing unchanged.

**Acceptance:**
- a test present at base, not ignored, `#[ignore]` at head -> `ignored_test`, High;
- a test absent at base, `#[ignore]` at head -> no `ignored_test`;
- `pre_existing_ignored_test_is_not_reported_as_new` still passes;
- dogfood on this repository's own change stops reporting the four born-ignored
  tests, and the receipt still proves red/green from the non-ignored unit tests.

**Not decided here:** whether a change whose only tests are born-ignored should
report something distinct and lower-severity. Deliberately deferred to a real
case; recorded in ADR-0028 Consequences so it is not mistaken for an oversight.

## P3 — changed-code mutation

### PG-301: mutation IR

Status: done (ADR-0011). `witdiff_core::mutation` defines the mutant as a byte
span plus an operator, with a deterministic ID derived from path, span and
operator so the same revision pair yields the same IDs across runs.

### PG-302: Rust mutation operators

Status: done. Equality flip, comparison boundary, logical flip, boolean literal
flip, condition negation, and numeric substitution.

Condition negation mutates in both directions where each is valid: an existing
`!` can be dropped, and an `if`/`while` condition can be negated. Addition is
limited to control-flow conditions because that is where `!` is always valid
syntax and always changes behavior; adding it to an arbitrary expression would
require matching every expression kind for no additional signal.

Numeric substitution maps `0` to `1` and any other literal to `0`, so the pair
always differs and covers the off-by-one boundary that tests most often miss.

Mutants are confined to changed lines and to code outside every `#[cfg(test)]`
module, enforced from the parsed tree rather than by text matching.

### PG-303: mutation receipt extension

Status: done without a v2. The roadmap predicted `witdiff.receipt.v2`, but no v1
semantics needed to change: the mutation report is a new optional field, so
`witdiff.receipt.v1` stays readable and a receipt written before the field
existed still parses.

## P4 — adapters

### PG-401/402/403: pytest, Vitest/Jest, Go adapters

Status: failure classification done (ADR-0012) and Python structural integrity
analysis done (ADR-0016). Targeted invocation not started.

The backlog described each adapter as owning discovery, failure classification,
targeted invocation and fingerprint additions. Only classification was built,
deliberately: discovery is already expressed by `test_globs` and
`extra_test_paths`, which are language-neutral, and adding it to the adapter
trait would duplicate a working mechanism behind a worse interface.

Implemented: `witdiff_core::framework` classifies cargo, pytest, Jest/Vitest and
Go output, selected explicitly via `verification.framework`. Before this, three
of four frameworks misclassified a genuine test failure as `CommandFailure`,
which cannot produce a proof.

Still open:

- targeted invocation for non-Rust frameworks, so a narrowed run is possible
  where the framework supports it;
- mutation operators (ADR-0011) for other languages.

Until those exist, a non-Rust repository gets a red/green proof and a
line-oriented integrity fallback rather than structural analysis.

JavaScript needs its own parser, unlike the other three runtimes, because Node
ships none. That was decided rather than deferred: ADR-0021 requires the
parser from the project under verification and reports the file as not analyzed
when there is none, and it is now verified against a real `acorn` and a real
`typescript` rather than against hand-written ASTs.

## P5 — integrations

### PG-500: CI gating and annotations

Status: done (ADR-0013). `--github-annotations` emits workflow commands for the
status and every finding, with escaping done in the CLI so no consumer
re-implements it. `.github/workflows/witdiff.yml` is a reusable workflow.

The gate policy distinguishes `no_changed_tests` (nothing to prove) from a
failed proof. `--strict` keeps its meaning; `--fail-on-no-changed-tests`
restores the previous fail-on-everything behavior.

### PG-501: generic MCP server

Status: done (ADR-0014). `crates/witdiff-mcp` serves `witdiff_inspect`,
`witdiff_verify` and `witdiff_receipt` over newline-delimited JSON-RPC 2.0 on
stdio, calling `witdiff-core` directly. It returns the receipt unchanged rather
than re-rendering it, and takes its gate verdict from `VerificationStatus::gate`,
so MCP cannot disagree with the CLI or CI.

The official Rust SDK (`rmcp`) was evaluated and rejected: version 3 requires
rustc 1.88 against this workspace's 1.78, so cargo silently substitutes version
2, and it pulls 68 packages including an async runtime. It also could not be
compiled in the development environment, and shipping a dependency whose
behavior was never observed is the failure this project exists to detect.

Implemented scope: `initialize`, `tools/list`, `tools/call`, `ping`. Everything
else returns `Method not found` rather than silence, so a client is told
plainly. Tool failures are results with `isError: true`, never protocol errors,
because a protocol error is invisible to the model.

### PG-502: GitHub check annotations

Map deterministic findings to PR annotations. Avoid a hosted service initially.

### PG-503: signed receipt

Status: designed, deliberately not implemented (ADR-0015).

The design work found that a signature over the receipt as currently shaped
would attest almost nothing. Two prerequisites must exist first:

- **PG-503a: a content digest over the verified inputs** (base and head
  revisions, effective test command, changed test contents, transplanted inline
  modules). Distinct from `workspace_fingerprint`, which is a staleness check
  and not a content hash — on a clean tree it is exactly SHA-256 of the empty
  string, so it does not distinguish one clean tree from another.
- **PG-503b: a checkable binding from receipt to revision**, including for
  uncommitted work, where `head_commit` alone is insufficient.

Key management and the goal of the attestation (tamper-evidence vs
non-repudiation) are open questions that must be decided before implementation.

### PG-504: report when a stored receipt is stale

Status: done. `witdiff receipt` compares the receipt's `head_commit` and
workspace fingerprint against the current state and reports divergence, in both
the human and `--json` forms. Two checks are needed because either alone misses
a change: the head commit catches a new commit, the fingerprint catches
uncommitted edits. An unverifiable check reports unknown rather than current.
