# ADR-0030: Trusted-policy mode derives security settings from the base revision

Status: accepted

## Context

`witdiff.toml` is read from the candidate working tree. A change under review can
therefore edit the very configuration that judges it:

- add `[[policy.rules]]` with `weight = "warn"` to waive a `removed_assertion`
  finding and reach `verified_with_warnings`;
- set `verification.base = "HEAD"` so there are no changed tests and the default
  gate passes as `no_changed_tests`;
- set `verification.sandbox_image = ""` to run the candidate's test command on the
  host;
- narrow `test_globs` / `extra_test_paths` so a weakened test is not classified;
- relax `[gate]` (though flags can only tighten a committed gate, the committed
  floor is itself candidate-controlled).

The mission requires that candidate-controlled configuration may be inspected and
reported but must not silently weaken trusted verification.

## Decision

Add an opt-in **trusted-policy mode** (`--trusted-policy` on `witdiff verify`, or
`trusted_policy: true` in the MCP `verify` tool, or `trusted-policy: true`
when calling WitDiff's reusable GitHub Actions workflow).

When enabled:

1. The base ref is resolved to an immutable commit. A base that resolves to
   `HEAD` is refused: the base must be an operator-approved commit, not the change
   under review.
2. Security-relevant configuration is read from the base revision's committed
   `witdiff.toml` (`git show <base>:witdiff.toml`). A missing base config is an
   explicit error, not a fallback to the candidate.
3. The candidate's config is still loaded and reported, but the effective values
   for these fields come from the base: `base`, `test_command`, `test_globs`,
   `extra_test_paths`, `framework`, `block_on_integrity_findings`,
   `targeted_test_selection`, `timeout_secs`, `flake_repeats`,
   `max_output_bytes`, `base_dependency_dirs`, `sandbox_image`, `sandbox_env`,
   `sandbox_network`, `signing_key`, `signing_failure_exit_code`, the mutation
   bounds, and the whole `[gate]` and `[policy]` sections.
4. Non-security settings (`project.language`, `mutation`, `coverage`) stay
   candidate-owned.
5. The command override (`--command` / MCP `command`) is ignored in trusted mode,
   because it is candidate-influenced.
6. The final gate uses the same resolved policy as the run. Explicit gate flags
   can tighten it, but the caller does not reload the working-tree policy after
   the receipt is collected.
7. The receipt records `trusted_policy`: the base commit, the source, every
   overridden field, and every candidate relaxation attempt (including a
   candidate-added `warn`/`ignore` rule or `ignore_path`).

The default is **off**, so existing developer workflows are unchanged. Trusted
mode is for CI and other settings where the base branch is operator-controlled.

## Consequences

- A candidate can no longer waive its own findings, choose a trivial base,
  disable the sandbox, or narrow classification in trusted mode.
- Trusted mode requires a committed base `witdiff.toml` and a base that is not
  `HEAD`. Repositories that verify uncommitted work against `HEAD` must keep
  using the default mode locally and enable trusted mode in CI.
- The guarantee is only as strong as the base: if the target branch itself is
  attacker-controlled, the policy is not trusted. The receipt names the base
  commit so this is auditable.
- This does not sandbox the candidate; it only stops configuration from weakening
  the verdict. Sandbox end-to-end isolation remains Milestone B work.

## Verification

`tests/trusted_policy.rs` covers the merge (security fields from base, relaxation
reporting, missing base config) and an end-to-end case where a candidate waiver
that yields `verified_with_warnings` without trusted mode is still blocked with
it.