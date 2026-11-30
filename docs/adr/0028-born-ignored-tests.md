# ADR-0028: A test that was never run cannot have been silenced

Status: accepted; implemented in `rustanalysis` with a regression test

## Context

`ignored_test` fires when a test is `#[ignore]` at head and was not at base.
That is the right signal for its purpose: an agent silencing a test that used
to run hides a regression behind an attribute.

The implementation cannot express that purpose. `rustanalysis.rs`:

```rust
let existing_at_base = base.as_ref().and_then(|shape| shape.get(&test.name));
let newly_ignored = !existing_at_base.is_some_and(|previous| previous.ignored);
if test.ignored && newly_ignored { /* High */ }
```

Three cases collapse into one:

| at base | at head | `newly_ignored` | correct? |
|---|---|---|---|
| not ignored | `#[ignore]` | true | yes — something was silenced |
| already `#[ignore]` | `#[ignore]` | false | yes — untouched history |
| **absent** | `#[ignore]` | true | **no — written that way** |

The third row is a test *born* ignored. Nothing was silenced, because nothing
previously ran. It reports as High severity with the message
``test `x` is marked #[ignore]``, which reads as an accusation of silencing and
is false.

## Evidence

Dogfooding the parser fix (ADR-0027) on this repository produced:

```text
status        : not_verified
reason        : blocked_by_integrity_finding
base + tests  : FAIL
red/green proven: true
integrity     : 4 finding(s), 4 high severity
  high crates/witdiff-core/tests/typescript_seven_parser.rs [ignored_test] ...
```

All four are tests added `#[ignore]`d from birth. None of them contributed
anything to the red/green proof — `test_command` is
`cargo test --all-targets --all-features`, which does not pass `--ignored`, so
they never ran. The proof came entirely from two non-ignored unit tests in
`jsscript.rs`, which failed on base on exactly the right assertions:

```text
test jsscript::tests::the_tool_resolves_the_parser_from_the_project ... FAILED
test jsscript::tests::a_parser_without_the_needed_capability_is_rejected_by_name ... FAILED
assertion failed: SUMMARY_SCRIPT.contains("paths: [projectDir]")
assertion failed: SUMMARY_SCRIPT.contains("capability")
```

So the finding is true in its narrow sense — those tests do not run in this
verification — and misleading in its stated one — nothing was silenced.

This is not specific to one change. This repository's convention is that tests
spawning Node are `#[ignore]`d and a separate CI job runs them, documented in
`AGENTS.md`: "CI runs the `--ignored` suite ... so this work cannot rot
silently." Every new end-to-end test in the repository therefore trips a High
finding that blocks verification.

ADR-0026 offers a waiver, and it works: `verify_end_to_end.rs` records a
`Weight::Ignore` override for `ignored_test` and asserts the waiver reaches the
receipt. Using it here would clear the gate by disabling the rule repo-wide,
which answers "did the patch weaken a conservative failure mode?" with yes.

## Decision

**Report `ignored_test` only when a test that ran at base no longer runs.**
A test absent at base is not reported as newly ignored.

The distinguishing fact is not the attribute at head, which is identical in both
cases, but the absence of a prior state. Silencing requires something to
silence.

Detection stays a comparison against the base revision, so ADR-0021's principle
applies unchanged: this is a Git-observable fact, not an inference about intent.

## Consequences

An agent silencing an existing test is still blocked at High — the behaviour that
protects against masking is untouched, and `newly_added_ignore_is_still_reported`
already covers the case that fires.

An agent gains nothing by adding a born-ignored test: it proves no behavior at
head either, so there is nothing to win that running it would not have won.

**Known residual, deliberately not closed here.** A change whose *only* tests are
born-ignored now produces no integrity finding and no red/green proof. Whether
that deserves a distinct lower-severity rule — "this change's tests do not run"
— is a separate question, and is better decided against a real case than
inferred from one. It is recorded here rather than in the open set so the next
reader does not assume the question was never asked.

## Alternatives considered

**Waive `ignored_test` in `witdiff.toml`.** Rejected: it clears this run by
turning off a real protection for every future change in the repository,
including the one it was invented for.

**Report born-ignored tests under a new, lower-severity rule name.** Deferred
rather than rejected, for the reason in Consequences. If the residual proves to
matter it should be introduced against evidence rather than speculation.

**Keep the rule as it is and rely on `test_command` including `--ignored`.**
Rejected as insufficient: the rule reads the attribute, not what ran, so the
finding fires regardless. It would improve proof coverage but does not address
the misattribution.