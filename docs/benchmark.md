# Adversarial benchmark

What WitDiff does when a change's correct verdict is known in advance.

The corpus is `benchmark/corpus/`, one directory per case. The runner is
`crates/witdiff-core/tests/adversarial_benchmark.rs`. Run it with:

```text
cargo test -p witdiff-core --test adversarial_benchmark -- --ignored --nocapture
```

## What this measures, and what it does not

It answers one question: **given a change whose correct verdict is known by
construction, does WitDiff reach it?**

It does **not** answer "how often does WitDiff catch a vacuous test in the
wild?" That question needs a corpus of real agent-generated pull requests, it is
still open in `docs/roadmap.md` (M9), and no number for it has been published.
None may be inferred from this corpus: every case here was written by someone
who already knew the answer. That is precisely what makes a case a regression
test and disqualifies it as a sample.

## Anatomy of a case

```text
benchmark/corpus/<case>/
  case.toml        name, language, required binaries, ground truth
  witdiff.toml     optional configuration overrides
  base/            the tree committed as the base revision
  change/          the candidate's uncommitted change, overlaid on base/
```

`change/` is optional — a production-only change is a case, not a mistake.

`case.toml`:

```toml
name = "a vacuous assertion cannot prove a fix"
language = "rust"
requires = []                       # binaries that must be runnable

[ground_truth]
status = "not_verified"             # a VerificationStatus token
reason = "base_also_passes"         # a Reason token (ADR-0025)
red_green_proven = false
findings = ["trivial_assertion"]    # every rule must be reported
forbidden_findings = []             # no rule here may be reported
require_waiver = false              # at least one finding must be waived
```

A case's `witdiff.toml` is parsed on top of the fixture defaults, so a case only
names what makes it different. A field the case does not name gets the
language's default test command and globs. Whether a field was named is read
from the TOML document rather than from the parsed `Config`, because
`Config::default()` already carries a Rust `test_command` — testing the parsed
value for emptiness silently ran `cargo test` in a Python fixture.

## Two rules that keep the corpus honest

**A case that cannot run is `skipped`, never `passed`.** A case declares the
binaries it needs; without them the runner prints `SKIP` and counts it
separately. A toolchain that disappears from CI therefore cannot quietly turn
the benchmark green — the summary says how many cases did not run.

**A miss fails the test.** There is no `allow_misses` escape hatch. When a case
disagrees with its ground truth, the report prints the expected and actual
status, reason and findings, the receipt's notes, and the failing run's own
output. A disagreement is investigated; it is not re-labelled.

## Adding a case

1. Create `benchmark/corpus/<case>/base/` with a repository that passes its own
   suite.
2. Add `change/` with the candidate's edit.
3. Write `case.toml` with the verdict that edit deserves.
4. Run the benchmark. If it disagrees, decide which is wrong — and if it is
   WitDiff, fix WitDiff and add a unit test for the defect.

`every_corpus_case_is_well_formed` is **not** ignored: it validates the corpus
data on every `cargo test`, so a malformed case fails fast rather than being
discovered by the slow run.

## What the corpus has found

The first run of the first version of this corpus reported 7 of 12 cases
passing. Five disagreements were investigated; four were wrong ground truth in
the cases (a fixture that was a removal rather than a weakening, a born-ignored
test that ADR-0028 deliberately does not report, a rule that only exists in the
shared engine, and the configuration bug above). The fifth was a real defect:

**One edit was reported as two findings.** `assert_eq!(x, 5)` becoming
`assert!(x != 6)` produced both `weakened_assertion` and `removed_assertion`,
because the pass that pairs an assertion with its replacement and the pass that
reports deletions answered the same question differently. Beyond the duplicate,
it had a consequence a reader would not predict: a repository that waived
`weakened_assertion` in `[policy.rules]` still had its gate blocked, by the
`removed_assertion` it never named. Both passes now work from one pairing
(`rustanalysis::weakening_findings` returns the base assertions it consumed),
with `a_weakened_assertion_is_not_also_reported_as_removed` and
`an_unrelated_predicate_does_not_excuse_a_removed_assertion` covering the two
directions.

## Known asymmetry the corpus records

`assertion_free_test` is a rule of the shared engine (`testshape`), which every
supported language except Rust uses. The Rust analyzer predates it and has no
equivalent, so a new Rust test that calls the code and asserts nothing produces
no finding. The corpus carries `python-assertion-free-test` rather than a Rust
version, so the gap is visible instead of hidden. Closing it is a change to the
Rust analyzer's rule set and needs its own decision.

`mock_substitution` (ADR-0031) deliberately does not have that problem: the
decision lives in `testshape::double_subject_root` and the Rust analyzer calls it,
so `mock-substitution` and `python-mock-substitution` exercise the same rule
through two different summarizers.

## Where it runs

The corpus runs in CI in the `rust` job (inside the `--ignored` suite) and in
the `cross-platform` job on macOS and Windows. Its Rust cases need nothing
beyond Git and Cargo; the Python cases declare `python3` and are reported
`skipped` on a platform without it.