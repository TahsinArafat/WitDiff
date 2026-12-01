# ADR-0031: A test that asserts a double's configured answer is mock substitution

Status: accepted

## Context

PG-201's original integrity list has one item left: *mock substitution around
changed behavior*.

The shape it names is a test that appears to check the changed code and cannot
fail for a behavioral reason, because the value it asserts is one the test
itself supplied:

```rust
let calc = Mock::new();
calc.expect_add().returning(|_, _| 5);
assert_eq!(calc.add(2, 3), 5);
```

The assertion is real, the comparison is exact, and the test passes whatever the
production code does. None of the existing rules see it: `trivial_assertion`
matches only rendered constants, `assertion_free_test` requires zero assertions,
and `weakened_assertion` compares a base assertion against its head counterpart —
so a *newly added* mock-asserting test has nothing to be compared to.

This matters more than the other rules because it is the shape an agent
produces when it is asked to write a regression test for a change it does not
understand: the test is added, the suite goes green, and the red/green
experiment still succeeds — the transplant fails on the base for an unrelated
reason, or the test passes on both and is reported `base_also_passes` without
saying why.

## Decision

Add a rule, `mock_substitution`, to the shared engine (`testshape`), so every
language gets it from one implementation rather than seven.

It fires when **all** of these hold:

1. the assertion is **newly introduced** — no assertion with the same normalized
   form exists in the base revision of that test;
2. its subject, resolved through the test's simple bindings, is a **call rooted
   at a name** (`calc.add(2, 3)`, not a bare `calc`);
3. that name is bound in the same test to an expression matching the language's
   **double vocabulary** (`Mock::new`, `MagicMock`, `new(Mock…)`, `mock(`,
   `double(`, `jest.fn(`, `createMock(`, …).

Severity is **High**, matching `trivial_assertion`: the test cannot fail for a
behavioral reason, and a high-severity finding is what blocks a verdict.

The vocabulary is a new field on `Operators` (`doubles`), supplied per language
like the comparison operators already are. The engine stays language-neutral; a
language supplies words, not rules.

### What is deliberately not detected

A double used as a **dependency** is not substitution:

```rust
let repo = Mock::new();          // the dependency is a double
repo.expect_find().returning(|| Some(3));
assert_eq!(service.count(), 3);  // the subject is the real code
```

The subject is `service.count()`, rooted at `service`, which is not a double, so
the rule does not fire. This is the common shape of a unit test and flagging it
would block a large fraction of legitimate suites.

Interaction verification (`mock.AssertExpectations(t)`, `verify(mock)`) is a
call, not an assertion, and is not matched.

A double that is the subject but is *not* bound in the test — a field, a
parameter, a `let` the summarizer could not resolve — is not reported. An
unresolvable subject is left alone rather than guessed at, the same conservative
direction the binding resolution already takes.

### Why a vocabulary and not a type analysis

Telling a double from a real object needs types, and the analyzers deliberately
work from syntax: a parser plus a normalized structure, no type checker, no
name resolution across files. A vocabulary is weaker but has a useful property —
**a miss is a false negative, never a false positive that blocks a genuinely
proven change.** The failure direction is the one this project can afford.

## Consequences

- A repository that asserts a double's configured answer on purpose can waive
  the rule in `[policy.rules]` with a reason (ADR-0026). The finding is still
  reported at its severity and still listed in `waivers`.
- The rule is only as good as the vocabulary. A project using an unlisted
  mocking library gets no finding, which is a silent gap rather than a wrong
  claim; extending a language's list is a one-line change.
- `assert!(mock.ping())` — a bare double call with no comparison — has subject
  `mock.ping()` and is caught. `assert_eq!(mock, 5)` is not, because the subject
  is the double itself rather than a call on it; asserting an object equals a
  scalar is not the substitution shape.

## Verification

`testshape::tests` covers the three required cases — positive (a newly added
mock assertion is reported), negative (a double used as a dependency is not),
and ambiguous (a pre-existing mock assertion is not reported, and a bare double
subject is not reported).

The adversarial corpus carries both directions across languages:
`benchmark/corpus/mock-substitution` (Rust, caught) and
`benchmark/corpus/dependency-mock-is-fine` (Rust, not caught), so a change that
widens the rule into a false positive fails the benchmark rather than a
reviewer's reading of it.