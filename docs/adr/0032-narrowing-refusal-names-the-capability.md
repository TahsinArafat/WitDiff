# ADR-0032: A narrowing refusal names the absent capability, not the missing tool

Status: accepted

## Context

ADR-0008 established that targeted test selection is attempted only when it is
provably equivalent to the full suite, and refused otherwise. Cargo is the one
framework with a real selection mechanism (`--test <target>`).

For every other framework the refusal already happened, but it was expressed as a
cargo question. `selection::unnarrowable_reason` began with:

```rust
if program != "cargo" {
    return Some("the configured test command is not a cargo invocation");
}
```

So a pytest repository that set `verification.targeted_test_selection = true` was
told its command "is not a cargo invocation". That is true and useless. It reads
as a misconfiguration to be corrected — install cargo, rewrite the command —
when the actual situation is that WitDiff has no narrowing for pytest and never
will until someone proves one equivalent. The note pointed the reader at the
wrong problem.

This is the same class of defect the project has fixed repeatedly: a message that
is technically accurate and operationally misleading. `Reason` exists so an agent
branches on a token rather than prose (ADR-0025); a refusal note is prose, and it
is the only thing the reader gets.

## Decision

Whether a narrowing strategy exists is a property of the **framework**, so the
framework answers it:

```rust
impl TestFramework {
    pub fn unnarrowable_reason(self) -> Option<&'static str>;
}
```

`Cargo` returns `None`. Every other framework returns a reason naming itself and
saying the full suite runs instead. `build_targeted_command` consults the
framework **before** the cargo-specific checks, so the two questions cannot be
confused:

1. does this framework have a narrowing strategy at all?
2. given that it does, can this particular command be narrowed safely?

Only cargo reaches question 2.

## Consequences

- The refusal is now a stated property of each framework rather than an accident
  of the configured program's name. Adding a framework forces the decision: it
  must either supply a strategy or state why it has none.
- `only_cargo_has_a_narrowing_strategy` enumerates the answer, so a new framework
  cannot be added without revisiting it.
- The receipt's note names the framework and the fallback, which is what a reader
  or an agent can act on. Nothing about the verdict changes: a refusal still runs
  the full suite and records `test_selection` as `full_suite`.
- The refusal remains the correct answer for now. Narrowing pytest to
  `tests/test_x.py::test_y` is not provably equivalent to `pytest -q`:
  collection-time errors, `conftest.py` side effects and session-scoped fixtures
  all run in one case and not the other. Proving equivalence is future work; this
  ADR only stops the refusal from lying about its own cause.

## Alternatives considered

- **Leave the cargo-shaped message.** Rejected: it is accurate and points at the
  wrong fix.
- **Implement narrowing for each framework and let equivalence be assumed.**
  Rejected, per ADR-0008: a receipt that names a narrower selection than what ran
  is a false claim in the machine-readable artifact.
- **Add a per-framework `supports_targeted_selection()` boolean.** Rejected in
  favour of returning the reason: a boolean would force every caller to invent
  its own wording, which is how the misleading message arose.

## Verification

`framework::tests::only_cargo_has_a_narrowing_strategy` enumerates every
framework and asserts the reason names the full-suite fallback.
`selection::tests::{refuses_frameworks_without_a_narrowing_strategy,
cargo_is_not_refused_for_lacking_a_strategy}` pin the ordering — a non-cargo
command is refused for the framework's sake, not for its program name — and the
adversarial corpus carries `targeted-selection-refuses`, which runs a real pytest
verification with narrowing requested and asserts the receipt says `full_suite`
with the framework named.