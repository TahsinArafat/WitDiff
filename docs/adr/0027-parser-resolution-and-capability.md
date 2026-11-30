# ADR-0027: Parser resolution uses Node's own algorithm, and a parser must declare what WitDiff needs from it

Status: accepted; verified against real `typescript@7`, `typescript@5`, `acorn@8` and `@babel/parser@8` after publication

## Context

ADR-0021 resolved each JavaScript parser by joining the project's `node_modules`
onto the package name and requiring the result by absolute path. That satisfied
the invariant ADR-0021 was written for — the tool runs from a temporary directory,
so resolution must be anchored to the project rather than to the tool.

The mechanism itself does not hold up, and the failure is silent.

Resolving an absolute directory path in Node does not consult the package's
`exports` map, and it does not walk up `node_modules`. Both are what a real
specifier resolution does. So **any package that ships no `main` field is
reported as not installed even when it is installed.**

ADR-0021's own end-to-end coverage could not have caught this: the fixture is
this repository, whose `package.json` pins `typescript: ^5.9.0`. Every parser
generation the analyzer was ever run against had a `main` field. The test suite
was green because the fixture never moved, which is the same failure ADR-0021
records for the acorn bugs, one generation further along.

## Evidence

Measured against a real `typescript@7.0.2`, the only parser installed:

```text
MISS @babel/parser: MODULE_NOT_FOUND
MISS acorn: MODULE_NOT_FOUND
MISS typescript: MODULE_NOT_FOUND
found: []
```

The package was installed. Its `package.json` explains why:

```text
version 7.0.2   main: undefined   type: module
exports["."]    "./lib/version.cjs"
```

The two resolution strategies, run against the same installed tree:

| parser | version | `main` | absolute path | `paths` |
|---|---|---|---|---|
| `@babel/parser` | 8.0.7 | `./lib/index.js` | OK | OK |
| `acorn` | 8.19.0 | `dist/acorn.js` | OK | OK |
| `typescript` | 7.0.2 | **absent** | **MODULE_NOT_FOUND** | OK |

Fixing resolution is necessary and not sufficient. Once resolved, the module is:

```text
exports: [ 'version', 'versionMajorMinor' ]
createSourceFile: undefined
```

`typescript@7` moved the compiler API to `typescript/unstable/*` subpaths. Its
root export is a version string. So the parser is found and still unusable, and
without a capability check the tool raises
`TypeError: ts.createSourceFile is not a function`.

The two failures need different messages, and neither fix alone produces one:

| change | message a TS 7 project receives |
|---|---|
| none | `no JavaScript parser available; install one of @babel/parser, acorn or typescript` |
| resolution only | `TypeError: ts.createSourceFile is not a function` |
| capability only | `no JavaScript parser available; ...` — the package is never seen |
| both | `typescript is installed but its root export no longer provides createSourceFile (typescript 7 moved the compiler API to typescript/unstable/*); install acorn or @babel/parser instead` |

The first row is the reported symptom: a project is told to install `typescript`
while holding `typescript`.

Verified against `typescript@5.9.3`, which keeps `main` and `createSourceFile`,
to confirm the working path is unchanged.

## Decision

1. **Resolve each candidate as a specifier rooted at the project**, via
   `require.resolve(name, { paths: [projectDir] })`. This is the lookup Node
   performs for a bare import. It honours `exports` and walks up `node_modules`,
   which additionally makes a parser in a monorepo root or an npm workspace
   reachable from a nested package.

2. **Each candidate declares the capability WitDiff needs from it** —
   `createSourceFile` for `typescript`, `parse` for `@babel/parser` and `acorn`.
   A parser that resolves without it is skipped with a stated reason. Detection
   is by capability, never by version string: the version that moved the API is
   not a number to hard-code, and the capability is what is actually required.

3. **A parser that is installed but unusable is reported as itself**, by name,
   with what was missing and what to do instead. It is never folded into "no
   parser available", which is the message that sends the user in circles.
   A parser that is present but unusable is still a conservative failure: the
   file is reported as not analyzed, per invariant 7.

Absolute paths are never used for resolution. No absolute path is placed in a
message: these strings reach findings and receipts, and paths stay relative
there.

The fixture that guards this is a real `typescript@7`, installed alongside the
existing `typescript@5` through an npm alias, since two versions of one package
cannot occupy one `node_modules` entry.

## Consequences

The analyzer now resolves parsers it previously could not see, and reports
installed-but-unusable ones accurately. Projects on `typescript@7` are told to
install `acorn` or `@babel/parser`; both parse the `.mjs`/`.js` suites in
question, so this is an actionable instruction rather than a dead end.

`typescript@7` is **not** supported as a parser. WitDiff does not read
`typescript/unstable/*`, whose API is not the `createSourceFile` surface the
traversal is written against. This is a deliberate limit, reported rather than
worked around, not a gap to be closed by falling back to weaker analysis.

The monorepo walk-up is a behavior change beyond the reported bug: a project
nested under a directory that has a parser now finds it. That is what Node does
for the project's own test runner, so matching it is the correct answer, but it
does mean a project can no longer assert "no parser" while having one on the
path.

## Alternatives considered

**Pin a known-good `typescript` and ignore `exports`.** Rejected: it leaves every
other parser on the same fragile path, and the next package to adopt
`exports`-only would fail the same way.

**Fall back to the line-based analyzer for TS 7 projects.** Rejected: the
line-based fallback is the weaker analysis the support matrix already warns
against using when a real parser is available. Here one *is* available — just
not under a name WitDiff can use.

**Support `typescript@7` via `typescript/unstable/*`.** Not rejected, deferred.
It is real additional scope against a new API surface, and it is not needed for
the `.mjs`/`.js` suites that prompted this: `acorn` covers them.