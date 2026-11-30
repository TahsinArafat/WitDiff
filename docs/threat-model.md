# Threat model

WitDiff is a deterministic evidence layer. Its claim is narrow: *the changed
dedicated tests pass here and fail on the base revision for a recognized
test-failure reason, under the inputs it records.* It is not a proof of program
correctness, and this document states what it does and does not defend against.

## Trust boundaries

- **WitDiff binary** — trusted. A compromised verifier can say anything; no
  receipt format can prevent that.
- **Operator key material** — trusted and supplied out of band. WitDiff never
  creates, stores, copies or logs a key.
- **Repository/exchange** — untrusted. Test commands, test files, config and
  policy may all come from the change under review.
- **Base revision** — normally trusted as the comparison point, but see the
  candidate-controlled-base caveat in scenario 2.

## Scenario 1 — Ordinary development (accidents)

Trust: developer and agent act in good faith but make mistakes.

Protected assets: the credibility of a green result; the developer's working tree.

Defends against: a test that also passes on base; an ignored or trivial
assertion; a removed assertion or matcher arm; a compile error mistaken for a
behavioral failure; evidence gathered before a final edit (staleness); a partial
transplant counted as complete.

Limitations: a test that asserts the wrong thing is still *verified* — it does
distinguish the revisions. WitDiff proves the test is credible, not sufficient.

## Scenario 2 — An unreliable coding agent (self-modification)

Trust: the agent may edit its own tests, config and gate policy to make the gate
pass.

Protected assets: the observation that a test was weakened; the distinction
between a proof and a policy waiver.

Defends against: weakened/removed assertions (still reported, even when waived);
integrity findings remaining in the receipt when a `[policy]` waiver stops them
blocking; a stale workspace being downgraded regardless of a passing command;
sandbox misconfiguration being refused rather than silently falling back to host.

**Limitations:** by default configuration and policy are loaded from the
candidate working tree. A candidate that controls `witdiff.toml` can narrow
`test_globs`, weaken `[policy]`, select `base = "HEAD"` (yielding
`no_changed_tests`, which passes the default gate), or disable the sandbox.
**Trusted-policy mode** (`--trusted-policy`, ADR-0030) closes this: security
settings come from the base revision's committed `witdiff.toml`, the candidate's
values are reported but not authoritative, and a base that resolves to `HEAD` is
refused. It is opt-in, so local uncommitted verification is unchanged; enable it
in CI where the base branch is operator-controlled. The guarantee is only as
strong as the base: a candidate who controls the target branch controls the
policy.

## Scenario 3 — Potentially hostile pull request

Trust: the candidate controls the test command, the tests and all code it runs.

Protected assets: the host, the operator's credentials and signing key, the CI
runner, other tenants.

Defends against (opt-in, `verification.sandbox_image`): running the test command
on the host by rewriting it into a named container; forwarding only an
allow-listed environment; optional `--network none`; removing the container on
timeout.

**Limitations:** the sandbox is opt-in and Docker-based; a configured-but-empty
image is now refused, but coverage and language-parser helpers still execute on
the host (D-11). Containers are not an unconditional guarantee of safe execution
of arbitrary hostile code. Signing keys must never be exposed to untrusted
execution; separate verification from privileged signing in CI.

## Tamper-evidence vs. non-repudiation

- The legacy signature attests *status + verification digest*. It does not bind
  reason, freshness, red/green flag, run outcomes, findings or waivers.
- The v2 attestation (`witdiff.attestation.v2`) binds all material claims.
- The provenance chain makes a *local* sequence consistent; it is not externally
  anchored. An attacker who can rewrite the whole file can replace the history.
- None of these identifies *who* produced a receipt. They show what was claimed
  and that it has not been edited since; they are tamper-evidence, not identity.
