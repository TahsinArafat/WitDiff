use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result};
use chrono::Utc;
use tempfile::TempDir;

use crate::{
    config::Config,
    framework::TestFramework,
    git::{GitRepo, WorktreeGuard},
    integrity::analyze_test_diff,
    model::{
        ChangeKind, ChangedFile, FailureKind, GatePolicy, InspectReport, IntegrityFinding, Receipt,
        RefusedInlineTests, RunResult, Severity, SplicedInlineTests, TestSelection,
        VerificationStatus,
    },
    runner::{CommandSpec, Sandbox},
    rustanalysis::analyze_rust_test_change,
    selection::{build_targeted_command, SelectionOutcome},
};

#[derive(Clone, Default)]
pub struct VerifyOptions {
    pub requested_base: Option<String>,
    pub command: Option<CommandSpec>,
    pub keep_worktree: bool,
    /// Derive security-relevant configuration from the base revision.
    ///
    /// When set, the candidate's `witdiff.toml` may be inspected and reported
    /// but cannot weaken the test command, classification, integrity policy,
    /// gate, sandbox or signing configuration. See ADR-0030.
    pub trusted_policy: bool,
    /// Test-only hook invoked after the evidence runs but before the final
    /// freshness snapshot.
    ///
    /// It exists so a regression test can deterministically move a tracked file
    /// during finalization and assert that the persisted verdict is downgraded
    /// *and* that the signature covers the downgraded status. Production callers
    /// leave it `None`.
    #[doc(hidden)]
    pub after_evidence_hook: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

impl std::fmt::Debug for VerifyOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VerifyOptions")
            .field("requested_base", &self.requested_base)
            .field("command", &self.command)
            .field("keep_worktree", &self.keep_worktree)
            .field("trusted_policy", &self.trusted_policy)
            .field("after_evidence_hook", &self.after_evidence_hook.is_some())
            .finish()
    }
}

/// Whether a changed path is WitDiff's own configuration.
///
/// `witdiff.toml` is not production code and not a test, so classifying it as
/// a production change meant the tool reported its own config as part of the
/// change under review — and a user who ran `witdiff init` to learn the schema
/// saw that init file contaminate their next inspect. Only the repository-root
/// file is meant here: a `witdiff.toml` in a subdirectory belongs to something
/// else and is ordinary content.
pub fn is_tool_config(path: &str) -> bool {
    path == "witdiff.toml"
}

pub fn inspect_repository(
    repo: &GitRepo,
    config: &Config,
    requested_base: Option<&str>,
) -> Result<InspectReport> {
    let base = repo.choose_base(requested_base.or(config.verification.base.as_deref()))?;
    let base_commit = repo.resolve_revision(&base)?;
    inspect_with_resolved_base(repo, config, &base, &base_commit)
}

/// Inspect a repository against an already-resolved base.
///
/// `base` is kept for display; `base_commit` is the immutable SHA every
/// operational read uses.
fn inspect_with_resolved_base(
    repo: &GitRepo,
    config: &Config,
    base: &str,
    base_commit: &str,
) -> Result<InspectReport> {
    let matcher = config.test_matcher()?;
    let changed_files = repo.changed_files(base_commit, &matcher)?;
    let changed_test_files = changed_files
        .iter()
        .filter(|f| f.is_test && !matches!(f.kind, ChangeKind::Deleted))
        .map(|f| f.path.clone())
        .collect();
    let changed_production_files = changed_files
        .iter()
        .filter(|f| !f.is_test && !is_tool_config(&f.path))
        .map(|f| f.path.clone())
        .collect();
    let inline_test_hints = repo.inline_test_hints(base_commit, &changed_files)?;

    Ok(InspectReport {
        repo_root: repo.root().display().to_string(),
        base: base.to_owned(),
        base_commit: base_commit.to_owned(),
        head_commit: repo.head_commit()?,
        workspace_dirty: repo.is_dirty()?,
        changed_files,
        changed_test_files,
        changed_production_files,
        inline_test_hints,
    })
}

/// A finalized receipt together with the policy that governed its run.
pub struct VerificationResult {
    pub receipt: Receipt,
    gate_policy: GatePolicy,
    pub signing_failure_exit_code: u8,
}

impl VerificationResult {
    /// Evaluate from exactly the resolved configuration, adding only caller
    /// strictness. Nothing here rereads the candidate or the moving base ref.
    pub fn gate_policy(&self, strict: bool, fail_on_no_changed_tests: bool) -> GatePolicy {
        self.gate_policy
            .clone()
            .tightened_by(strict, fail_on_no_changed_tests)
    }
}

pub fn verify_repository(
    repo: &GitRepo,
    config: &Config,
    options: VerifyOptions,
) -> Result<Receipt> {
    Ok(verify_repository_with_policy(repo, config, options)?.receipt)
}

/// Run verification and retain its effective policy for CLI or MCP gating.
/// The receipt-only API and its serialized schema remain unchanged.
pub fn verify_repository_with_policy(
    repo: &GitRepo,
    config: &Config,
    options: VerifyOptions,
) -> Result<VerificationResult> {
    // Resolve the base before loading policy: trusted mode reads the policy from
    // the base revision, so the base must be known first.
    let requested_base = options
        .requested_base
        .clone()
        .or_else(|| config.verification.base.clone());
    let base_name = repo.choose_base(requested_base.as_deref())?;
    let base_sha = repo.resolve_revision(&base_name)?;
    let (effective_config, trusted_policy_report) = if options.trusted_policy {
        if base_sha == repo.head_commit()? {
            anyhow::bail!(
                "trusted verification refuses a base that resolves to HEAD; the base must be \
                 an operator-approved commit, not the change under review"
            );
        }
        let base_text = repo.show_file_at(&base_sha, "witdiff.toml")?;
        let (config, report) = Config::load_trusted(base_text.as_deref(), config, &base_sha)?;
        (config, Some(report))
    } else {
        (config.clone(), None)
    };
    let config = &effective_config;
    let inspect = inspect_with_resolved_base(repo, config, &base_name, &base_sha)?;
    // `base_ref` is for display and the legacy digest (whose bytes must stay
    // stable for old receipts); `base` is the immutable commit every
    // operational read and the strong input manifest use.
    let base_ref = inspect.base.clone();
    let base = inspect.base_commit.clone();
    let configured = if options.trusted_policy {
        // A command override is candidate-influenced through MCP; trusted mode
        // uses the base revision's command.
        CommandSpec::from_vec(config.verification.test_command.clone())?
    } else {
        match options.command {
            Some(command) => command,
            None => CommandSpec::from_vec(config.verification.test_command.clone())?,
        }
    };

    // Decide once, before any evidence is collected, so the head, control and
    // base runs all use the same command. Narrowing after the head run would
    // make the two sides of the experiment incomparable.
    let mut selection_notes = Vec::new();
    let (command, test_selection) = if config.verification.targeted_test_selection {
        let (narrowed, outcome) = build_targeted_command(
            &configured,
            config.verification.framework()?,
            &inspect.changed_test_files,
        );
        match outcome {
            SelectionOutcome::Targeted(targets) => {
                selection_notes.push(format!(
                    "test selection: ran only the changed dedicated test targets ({})",
                    targets.join(", ")
                ));
                (narrowed, TestSelection::Targeted)
            }
            SelectionOutcome::NoTargets => {
                selection_notes.push(
                    "targeted test selection was requested but the changed tests do not map to individually selectable cargo targets; the full suite was run instead"
                        .to_owned(),
                );
                (configured, TestSelection::FullSuite)
            }
            SelectionOutcome::NotNarrowable(reason) => {
                selection_notes.push(format!(
                    "targeted test selection was requested but is not safe here because {reason}; the full suite was run instead"
                ));
                (configured, TestSelection::FullSuite)
            }
        }
    } else {
        (configured, TestSelection::FullSuite)
    };
    let effective_test_command = Some(command.as_vec());

    // Built once: head, control, experiment, coverage and the language
    // analyzers must all be sandboxed identically, or the runs would not be
    // comparable. A configured-but-empty image is refused rather than silently
    // running on the host.
    crate::runner::Sandbox::validate_config(&config.verification)?;
    let sandbox = Sandbox::from_config(&config.verification);

    let before = repo.workspace_fingerprint(&base)?;
    let inputs_before = repo.fingerprint_inputs(&base)?;
    let integrity_findings = collect_integrity(repo, &base, &inspect, config, sandbox.as_ref())?;

    // The strong identity of the inputs, collected once from the working tree
    // the HEAD run will execute. Unlike the legacy digest this covers the
    // production content that was actually verified, so two uncommitted
    // production trees under one HEAD cannot share an identity.
    let input_manifest = crate::digest::collect_manifest(
        repo,
        &base,
        &base_ref,
        &inspect.head_commit,
        &command.as_vec(),
        test_selection.as_str(),
        config,
        &inspect.changed_files,
    )?;
    let inputs_digest = Some(crate::digest::manifest_digest(&input_manifest));

    let timeout = config.verification.timeout_secs.map(Duration::from_secs);
    let framework = config.verification.framework()?;
    // A test command that cannot start must not discard the run: the receipt
    // still carries every integrity finding, which was computed before this
    // point and does not depend on the command (ADR-0019).
    let mut missing_program: Option<String> = None;
    // A failing run is repeated, so a flaky workspace cannot be reported as a
    // broken one. A passing run is not: it has nothing to distinguish.
    let repeats = config.verification.flake_repeats.max(1);
    let mut unstable: Vec<String> = Vec::new();
    let mut head_outcome = crate::run::run_repeating(
        &command,
        repo.root(),
        config.verification.max_output_bytes,
        timeout,
        framework,
        sandbox.as_ref(),
        repeats,
        config.verification.flake_symmetric,
    );
    if let Ok(outcome) = &mut head_outcome {
        attach_test_report(
            &mut outcome.result,
            repo.root(),
            &config.verification,
            framework,
        );
    }
    if let Ok(outcome) = &head_outcome {
        if !outcome.stability.is_evidence() {
            unstable.push(format!(
                "the workspace run is flaky: {} of {} runs passed, so it is not \
                 evidence that the workspace is green",
                outcome.observed_successes, outcome.repeats
            ));
        }
    }
    let head_run = match head_outcome.map(|outcome| outcome.result) {
        Ok(result) => result,
        Err(error) => {
            let program = command.as_vec().first().cloned().unwrap_or_default();
            if !is_missing_program_error(&error) {
                return Err(error);
            }
            missing_program = Some(program);
            RunResult::not_started(
                &command.as_vec(),
                &repo.root().display().to_string(),
                &format!("{error:#}"),
            )
        }
    };

    let mut splice_notes: Vec<String> = Vec::new();
    let mut spliced_inline_tests: Vec<SplicedInlineTests> = Vec::new();
    let mut refused_inline_tests: Vec<RefusedInlineTests> = Vec::new();

    let mut notes = selection_notes;
    notes.append(&mut splice_notes);
    if head_run.timed_out {
        notes.push(format!(
            "the test command exceeded the configured timeout of {} seconds and was terminated; this does not establish that the change is correct",
            config.verification.timeout_secs.unwrap_or_default()
        ));
    }
    if let Some(program) = &missing_program {
        notes.push(format!(
            "the configured test command could not be started because `{program}` was not found. No proof was attempted, so the status is not_verified; the integrity findings above were still computed and do not depend on that program."
        ));
        if let Some(hint) = install_hint(program, config.verification.framework().ok()) {
            notes.push(hint);
        }
    }

    let mut base_control_run = None;
    let mut base_run = None;
    let mut red_green_proven = false;
    // A green run that executed zero tests is not evidence. Detect it from the
    // framework's own summary rather than guessing from the exit code.
    let head_ran_zero = head_run.success
        && (framework.zero_tests_executed(&head_run.stdout, &head_run.stderr)
            || head_run
                .test_evidence
                .as_ref()
                .is_some_and(|evidence| evidence.executed == 0));
    // The machine-readable "why", parallel to `notes`. Set at each branch that
    // decides a status, so a caller never has to parse the prose.
    let mut reason = crate::model::Reason::Unrecorded;
    // Findings that were observed but whose effect on the verdict was waived by
    // the committed policy. Recorded in the receipt, never removed from
    // `integrity_findings`.
    let mut waivers: Vec<crate::policy::Waiver> = Vec::new();
    let mut status = if missing_program.is_some() {
        // No experiment: a proof requires the command to run.
        reason = crate::model::Reason::TestCommandUnavailable;
        VerificationStatus::NotVerified
    } else if !head_run.success {
        reason = crate::model::Reason::HeadTestsFailed;
        VerificationStatus::HeadFailed
    } else if head_ran_zero {
        reason = crate::model::Reason::NoTestsExecuted;
        notes.push(
            "the workspace test command exited successfully but ran zero tests, so the green run is not evidence that the change is correct"
                .to_owned(),
        );
        VerificationStatus::NotVerified
    } else if inspect.changed_test_files.is_empty()
        && inspect.inline_test_hints.is_empty()
        && !inspect
            .changed_files
            .iter()
            .any(|file| file.is_test && matches!(file.kind, ChangeKind::Deleted))
    {
        // With no dedicated test *and* no inline-test candidate there is
        // nothing to transplant, so no experiment can be run. A deleted test is
        // excluded here: it is a change to the evidence and must be reported,
        // not silently accepted as "nothing to prove".
        reason = crate::model::Reason::NoDedicatedTestsChanged;
        VerificationStatus::NoChangedTests
    } else {
        // Allocate the control and experiment directories. By default they are
        // the same worktree, used sequentially. With `isolate_experiments` they
        // are two independent checkouts of the base revision, so a control run
        // that writes files, edits config or leaves a database behind cannot
        // contaminate the experiment. The two differ only by the transplant and
        // any configured dependency directories.
        let tmp = if options.keep_worktree {
            None
        } else {
            Some(TempDir::new().context("failed to allocate temporary verification directory")?)
        };
        let allocate = |name: &str| -> Result<PathBuf> {
            match &tmp {
                Some(dir) => Ok(dir.path().join(name)),
                None => Ok(TempDir::new()
                    .context("failed to allocate retained verification directory")?
                    .keep()
                    .join(name)),
            }
        };
        let isolate = config.verification.isolate_experiments;
        let (control_dir, experiment_dir) = if isolate {
            (allocate("control")?, allocate("experiment")?)
        } else {
            let shared = allocate("base")?;
            (shared.clone(), shared)
        };
        // RAII: each worktree is removed on every exit path, including an early
        // `?` from patch application or test spawning.
        let mut guards = vec![WorktreeGuard::create(repo, &control_dir, &base)?];
        if experiment_dir != control_dir {
            guards.push(WorktreeGuard::create(repo, &experiment_dir, &base)?);
        }

        // Retain here, immediately, rather than at the end of a successful
        // experiment. `--keep-worktree` is a request about the *worktree*, not
        // about the verdict, so it has to hold in every outcome: a base control
        // failure, an error partway through the experiment, and a panic all
        // exit through a path that never reached the cleanup. Measured: a run
        // that printed "base worktree retained at <path>" left nothing at that
        // path, because retention sat in the `Ok` arm of the result match and
        // every other path dropped the guard and removed it.
        //
        // Doing it here also means the note cannot disagree with the
        // filesystem: it is written from the same value the guard will honour,
        // and there is no later step that can remove what it named.
        if options.keep_worktree {
            for guard in &mut guards {
                let retained = guard.retain();
                notes.push(format!("base worktree retained at {}", retained.display()));
            }
        }

        // A gitignored dependency directory does not exist in a worktree, so
        // the base control run cannot start. Link the workspace's copy in when
        // the operator configured it AND the lockfile did not change — see
        // `basedeps` for why that guard is load-bearing rather than cautious.
        // In the default mode both runs share one directory, so link once.
        let mut linked: Vec<&Path> = Vec::new();
        for directory in [&control_dir, &experiment_dir] {
            if linked.contains(&directory.as_path()) {
                continue;
            }
            linked.push(directory.as_path());
            let linking = crate::basedeps::link_dependencies(
                repo.root(),
                directory,
                &config.verification.base_dependency_dirs,
                crate::basedeps::lockfiles_unchanged(repo, &base, &inspect.head_commit),
            )?;
            if let Some(note) = linking.note() {
                notes.push(note);
            }
        }

        // Control experiment: the untouched base must pass before we can attribute
        // a later failure to the transplanted regression tests.
        let mut control_outcome = crate::run::run_repeating(
            &command,
            &control_dir,
            config.verification.max_output_bytes,
            timeout,
            framework,
            sandbox.as_ref(),
            repeats,
            config.verification.flake_symmetric,
        );
        if let Ok(outcome) = &mut control_outcome {
            attach_test_report(
                &mut outcome.result,
                &control_dir,
                &config.verification,
                framework,
            );
        }
        if let Ok(outcome) = &control_outcome {
            if !outcome.stability.is_evidence() {
                unstable.push(format!(
                    "the base control run is flaky: {} of {} runs passed, so no \
                     failure can be attributed to the changed tests",
                    outcome.observed_successes, outcome.repeats
                ));
            }
        }
        let control_result = control_outcome.map(|outcome| outcome.result);
        let experiment_result = match control_result {
            Ok(control) if control.success => {
                let control_ran_zero = framework
                    .zero_tests_executed(&control.stdout, &control.stderr)
                    || control
                        .test_evidence
                        .as_ref()
                        .is_some_and(|evidence| evidence.executed == 0);
                base_control_run = Some(control);
                if control_ran_zero {
                    reason = crate::model::Reason::BaseControlNoTests;
                    notes.push(
                        "the pristine base control ran zero tests, so it cannot establish that the suite runs"
                            .to_owned(),
                    );
                    Ok(None)
                } else {
                    (|| -> Result<Option<BaseExperiment>> {
                        let mut tracked_tests: Vec<String> = Vec::new();
                        // A deleted dedicated test cannot be transplanted, so it is
                        // an incomplete transplant and prevents a complete proof.
                        let mut blocked_tests: Vec<String> = inspect
                            .changed_files
                            .iter()
                            .filter(|file| file.is_test && matches!(file.kind, ChangeKind::Deleted))
                            .map(|file| file.path.clone())
                            .collect();
                        for file in inspect.changed_files.iter().filter(|f| {
                            f.is_test && f.tracked && !matches!(f.kind, ChangeKind::Deleted)
                        }) {
                            // A rename whose source path was production code cannot be
                            // transplanted as a test-only change: including the old
                            // path would pull the production file's diff onto base
                            // and make the experiment prove nothing about the test.
                            let from_production =
                                file.previous_path.is_some() && !file.previous_is_test;
                            if from_production || file.path_is_lossy {
                                blocked_tests.push(file.path.clone());
                                continue;
                            }
                            if let Some(previous) = &file.previous_path {
                                tracked_tests.push(previous.clone());
                            }
                            tracked_tests.push(file.path.clone());
                        }
                        tracked_tests.sort();
                        tracked_tests.dedup();
                        let untracked_tests: Vec<String> = inspect
                            .changed_files
                            .iter()
                            .filter(|f| f.is_test && !f.tracked && !f.path_is_lossy)
                            .map(|f| f.path.clone())
                            .collect();

                        let patch = repo.diff_for_paths(&base, &tracked_tests, 3)?;
                        repo.apply_patch(&experiment_dir, &patch)?;
                        let untransplanted =
                            repo.copy_untracked_files(&experiment_dir, &untracked_tests)?;
                        blocked_tests.extend(untransplanted);

                        // Inline `#[cfg(test)]` modules live in production files, so
                        // they were not part of the patch above. Splice them in
                        // separately; a file that cannot be spliced safely is
                        // recorded rather than approximated (ADR-0010).
                        let mut spliced = Vec::new();
                        let mut refused = Vec::new();
                        splice_inline_tests_into(
                            repo,
                            &experiment_dir,
                            &base,
                            &inspect.changed_files,
                            &inspect.inline_test_hints,
                            &mut blocked_tests,
                            &mut spliced,
                            &mut refused,
                        )?;

                        let mut experiment = crate::run::run_repeating(
                            &command,
                            &experiment_dir,
                            config.verification.max_output_bytes,
                            timeout,
                            framework,
                            sandbox.as_ref(),
                            repeats,
                            config.verification.flake_symmetric,
                        )?;
                        attach_test_report(
                            &mut experiment.result,
                            &experiment_dir,
                            &config.verification,
                            framework,
                        );
                        if !experiment.stability.is_evidence() {
                            unstable.push(format!(
                                "the base experiment is flaky: {} of {} runs passed, so \
                             the failure is not evidence of a behavioural regression",
                                experiment.observed_successes, experiment.repeats
                            ));
                        }
                        Ok(Some(BaseExperiment {
                            result: experiment.result,
                            blocked_tests,
                            spliced,
                            refused,
                        }))
                    })()
                }
            }
            Ok(control) => {
                if control.timed_out {
                    reason = crate::model::Reason::BaseControlTimedOut;
                    notes.push("the pristine base revision exceeded the configured timeout, so WitDiff cannot attribute a later failure to the changed tests".into());
                } else if control.is_missing_program() {
                    // Distinct from "the base failed its tests": the command
                    // never started, so the receiver's remedy is the toolchain
                    // or the dependency directory, not the code.
                    reason = crate::model::Reason::TestCommandUnavailable;
                    notes.push("the configured test command could not be started in the base worktree, so no comparison was possible".into());
                } else {
                    reason = crate::model::Reason::BaseControlFailed;
                    notes.push("the pristine base revision does not pass the configured test command, so WitDiff cannot attribute a later failure to the changed tests".into());
                }
                base_control_run = Some(control);
                Ok(None)
            }
            Err(error) => Err(error),
        };

        // Surface a cleanup failure only when the experiment itself succeeded;
        // otherwise the experiment error is the actionable one and the guard's
        // `Drop` still performs best-effort removal.
        let experiment = match experiment_result {
            Ok(result) => {
                // `--keep-worktree` already retained the guards just after they
                // were created, so there is nothing to do here for that case.
                if !options.keep_worktree {
                    for guard in &mut guards {
                        guard.remove()?;
                    }
                }
                result
            }
            Err(error) => return Err(error),
        };

        match experiment {
            None => VerificationStatus::NotVerified,
            Some(BaseExperiment {
                result,
                blocked_tests,
                spliced,
                refused,
            }) => {
                spliced_inline_tests = spliced;
                refused_inline_tests = refused;
                for blocked in &blocked_tests {
                    notes.push(format!(
                        "changed test {blocked} was not transplanted: it was renamed from a non-test path, its name is not representable as UTF-8, or it could not be read/copied into the base worktree, so a complete test-only transplant could not be constructed for it"
                    ));
                }
                let candidate_status = match result.failure_kind {
                    Some(FailureKind::TestFailure)
                        if !result.success
                            && base_failure_is_unrelated(&result, &inspect.changed_test_files) =>
                    {
                        reason = crate::model::Reason::UnrelatedFailure;
                        notes.push(
                            "the base failure is attributed by the test report to tests that were not changed, so it is not evidence about this change"
                                .to_owned(),
                        );
                        VerificationStatus::NotVerified
                    }
                    Some(FailureKind::TestFailure) if !result.success => {
                        // The proof is only a proof if the suite is not flaky.
                        // `red_green_proven` was set here before any stability
                        // check, which claimed a proof from an unstable run —
                        // and an unstable run's failure is exactly the one that
                        // could have been a flake.
                        let flaky = !unstable.is_empty();
                        red_green_proven = !flaky;
                        // A finding blocks unless the committed policy says
                        // otherwise. The finding itself is untouched: it stays
                        // in `integrity_findings` and is still printed. Only
                        // its effect on the verdict changes, and every waived
                        // finding is recorded in `waivers` so a reader can see
                        // that a rule was silenced and why. See ADR-0026.
                        let blocking: Vec<_> = integrity_findings
                            .iter()
                            .filter(|f| config.policy.blocks(&f.rule, &f.path, f.severity.clone()))
                            .collect();
                        // Named for what it means now: a finding blocks
                        // unless the policy says otherwise.
                        let blocked = !blocking.is_empty();
                        waivers = config.policy.waivers(
                            &integrity_findings
                                .iter()
                                .map(|f| (f.rule.clone(), f.path.clone(), f.severity.clone()))
                                .collect::<Vec<_>>(),
                        );
                        if flaky {
                            reason = crate::model::Reason::ExperimentUnstable;
                            notes.push(
                                "red/green behavior was observed, but a run in the \
                                 experiment did not give the same answer twice, so the \
                                 result is not evidence"
                                    .into(),
                            );
                            VerificationStatus::NotVerified
                        } else if config.verification.block_on_integrity_findings && blocked {
                            reason = crate::model::Reason::BlockedByIntegrityFinding;
                            notes.push("red/green behavior was observed, but high-severity test-integrity findings block verification".into());
                            VerificationStatus::NotVerified
                        } else if !blocked_tests.is_empty() {
                            // Proof came from a partial transplant. The
                            // experiment cannot speak for the excluded files.
                            reason = crate::model::Reason::PartialTransplant;
                            notes.push("red/green behavior was observed, but not every changed test could be transplanted, so the result is not a complete proof".into());
                            VerificationStatus::NotVerified
                        } else if integrity_findings.is_empty() {
                            reason = crate::model::Reason::Proven;
                            VerificationStatus::Verified
                        } else {
                            reason = crate::model::Reason::ProvenWithIntegrityWarnings;
                            VerificationStatus::VerifiedWithWarnings
                        }
                    }
                    Some(FailureKind::CompileError) if !result.success => {
                        reason = crate::model::Reason::TestDidNotCompileOnBase;
                        notes.push("the transplanted test did not compile against the base revision; v0.1 treats compile failure as incompatible rather than behavioral red/green proof".into());
                        VerificationStatus::BaseIncompatible
                    }
                    Some(FailureKind::Timeout) if !result.success => {
                        reason = crate::model::Reason::BaseExperimentTimedOut;
                        notes.push("the base + changed-tests run exceeded the configured timeout; a suite that does not terminate cannot demonstrate a behavioral regression".into());
                        VerificationStatus::NotVerified
                    }
                    _ if result.success => {
                        reason = crate::model::Reason::BaseAlsoPasses;
                        notes.push("changed tests also pass on the base revision; they do not prove the behavioral change".into());
                        VerificationStatus::NotVerified
                    }
                    _ => {
                        reason = crate::model::Reason::UnrecognizedFailureKind;
                        notes.push("base+changed-tests command failed, but not with a recognized test assertion failure".into());
                        VerificationStatus::NotVerified
                    }
                };
                base_run = Some(result);
                candidate_status
            }
        }
    };

    // Reported here rather than before the experiment: whether an inline test
    // module could be transplanted is only known once the splice has been
    // attempted. Checking earlier made the condition always true and produced
    // this note for files that were in fact spliced.
    let unspliced: Vec<&String> = inspect
        .inline_test_hints
        .iter()
        .filter(|hint| {
            !spliced_inline_tests
                .iter()
                .any(|entry| &entry.path == *hint)
                && !refused_inline_tests
                    .iter()
                    .any(|entry| &entry.path == *hint)
        })
        .collect();
    if !unspliced.is_empty() {
        notes.push(format!(
            "possible inline Rust tests changed inside production files: {}; no inline test module could be transplanted, so they were not part of the proof",
            unspliced
                .iter()
                .map(|path| path.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    // Mutation runs last and its result is deliberately not consulted above:
    // it is supplementary evidence that can never change `status` (ADR-0011).
    // It runs against the head revision in its own worktree, so it cannot
    // disturb the developer's working tree.
    let mutation = if config.verification.mutation {
        // Which source files this language mutates. Rust and Python have
        // collectors (ADR-0011, ADR-0033); a framework with none gets no
        // mutants and a note, rather than an absent section that reads as
        // "nothing survived".
        let source_extension = match framework {
            TestFramework::Cargo => Some("rs"),
            TestFramework::Pytest => Some("py"),
            _ => None,
        };
        let production_paths: Vec<String> = match source_extension {
            Some(extension) => inspect
                .changed_files
                .iter()
                .filter(|file| {
                    !file.is_test
                        && !matches!(file.kind, ChangeKind::Deleted)
                        && !file.path_is_lossy
                        && file.path.ends_with(&format!(".{extension}"))
                })
                .map(|file| file.path.clone())
                .collect(),
            None => {
                notes.push(format!(
                    "mutation is not available for {}; the red/green evidence above is unaffected",
                    framework.as_str()
                ));
                Vec::new()
            }
        };
        match crate::mutation_runner::analyze_mutations(
            repo,
            config,
            &command,
            &base,
            &production_paths,
            timeout,
            framework,
        ) {
            Ok(report) => report,
            Err(error) => {
                // A mutation failure must not fail the verification: the
                // red/green evidence is already collected and remains valid.
                notes.push(format!(
                    "mutation analysis did not complete: {error}; the red/green evidence above is unaffected"
                ));
                None
            }
        }
    } else {
        None
    };
    if let Some(report) = &mutation {
        if report.survived > 0 {
            notes.push(format!(
                "{} mutant(s) survived: the changed tests do not detect the listed behavior changes",
                report.survived
            ));
        }
        for note in &report.notes {
            notes.push(format!("mutation: {note}"));
        }
    }

    // The digest identifies the verified inputs, which the workspace
    // fingerprint cannot: on a clean tree the fingerprint is SHA-256 of the
    // empty string (ADR-0015).
    let production_paths: Vec<String> = inspect
        .changed_files
        .iter()
        .filter(|file| !file.is_test && !matches!(file.kind, ChangeKind::Deleted))
        .map(|file| file.path.clone())
        .collect();
    let verification_digest = crate::digest::collect(
        repo,
        &base,
        &inspect.head_commit,
        &command.as_vec(),
        &inspect.changed_test_files,
        &production_paths,
    )
    .map(|digest| digest.as_str().to_owned())
    .map_err(|error| {
        // A digest failure must not fail the verification, but it must not be
        // silent either: a receipt without a digest cannot be attested.
        notes.push(format!(
            "the verification digest could not be computed: {error}; this receipt identifies no verified inputs"
        ));
        error
    })
    .ok();

    // Coverage re-runs the suite, so it costs a second full test run and is
    // off by default. It runs last and its result is never consulted above: it
    // is supplementary evidence, like mutation (ADR-0011), and a failure to
    // measure it must not undo a proof already established.
    let coverage = if config.verification.coverage {
        let rust_timeout = timeout.unwrap_or_else(|| Duration::from_secs(600));
        match crate::coverage::collect(
            repo,
            &base,
            &command,
            &production_paths,
            rust_timeout,
            sandbox.as_ref(),
        ) {
            Ok(report) => Some(report),
            Err(error) => {
                notes.push(format!(
                    "coverage was requested but could not be measured: {error}; the \
                     red/green evidence above is unaffected"
                ));
                None
            }
        }
    } else {
        None
    };
    if let Some(report) = &coverage {
        match report.covered_percent() {
            Some(percent) => notes.push(format!(
                "coverage: {} of {} changed line(s) executed by the tests ({percent:.0}%)",
                report.changed_lines_covered, report.changed_lines
            )),
            None => notes.push("coverage: no changed production lines were measurable".to_owned()),
        }
    }

    // The environment is collected separately from the digest: the digest is
    // about *what* was verified and is recomputed later for freshness, while
    // this is about *where*. Folding it in would make every older receipt
    // report stale inputs the moment the toolchain changed.
    let environment = crate::environment::collect(repo, &command.as_vec());

    // Signing is deliberately *after* the freshness check below: a signature
    // computed over an earlier status would describe a different receipt than
    // the one persisted. See the finalization block at the end of this function.

    if let Some(hook) = &options.after_evidence_hook {
        hook();
    }

    let after = repo.workspace_fingerprint(&base)?;
    let mut evidence_fresh = before == after;
    if !evidence_fresh {
        // Name what moved, but summarize: a first build can touch hundreds of
        // paths under `target/`, and dumping them buries the one that matters.
        // A bare "something changed" is unhelpful; an exhaustive list is
        // unusable. The signal is the handful of source-level paths, so build
        // output is grouped and counted rather than enumerated.
        let inputs_after = repo.fingerprint_inputs(&base)?;
        let mut moved: Vec<&str> = Vec::new();
        for (path, digest) in &inputs_after {
            match inputs_before.get(path) {
                Some(previous) if previous == digest => {}
                _ => moved.push(path),
            }
        }
        for path in inputs_before.keys() {
            if !inputs_after.contains_key(path) {
                moved.push(path);
            }
        }
        moved.sort_unstable();
        moved.dedup();

        let (build_output, source_paths): (Vec<&str>, Vec<&str>) =
            moved.iter().partition(|path| is_build_output(path));

        if is_build_output_only(&moved) {
            // The suite wrote files, and only files it was always going to
            // write. The verified inputs did not move, so the evidence still
            // describes them. Reported as a fact rather than as staleness: a
            // run that produces `__pycache__` on a machine whose Python writes
            // bytecode must not lose its gate to its own artifacts.
            evidence_fresh = true;
            notes.push(format!(
                "{} build-output path(s) appeared while the tests ran; they are not \
                 part of the verified inputs, so the evidence remains fresh",
                build_output.len()
            ));
        } else {
            let mut detail = Vec::new();
            if !source_paths.is_empty() {
                detail.push(format!("changed: {}", source_paths.join(", ")));
            }
            if !build_output.is_empty() {
                detail.push(format!(
                    "{} build-output path(s) also appeared",
                    build_output.len()
                ));
            }
            if detail.is_empty() {
                detail.push(
                    "the changed content could not be attributed to a specific path".to_owned(),
                );
            }

            notes.push(format!(
                "workspace changed while verification was running, so the evidence is stale ({}). If a tracked file changed, commit it and re-run. Build output should be listed in .gitignore.",
                detail.join("; ")
            ));
        }
        // Guarded on the verdict, not on entering the block: a run whose only
        // movement was build output now sets `evidence_fresh` back to true
        // inside this block, and downgrading here regardless would erase a
        // proof for artifacts the receipt just called irrelevant.
        if !evidence_fresh && status.is_verified() {
            status = VerificationStatus::NotVerified;
            // The reason must move with the status: a `not_verified` receipt
            // still carrying `proven` would tell a gate reading the machine
            // token that a stale run was a proof.
            reason = crate::model::Reason::StaleEvidence;
        }
    }

    // An unstable suite is reported whatever the status came out as. A flaky
    // workspace run or control run does not reach the proof branch above, so
    // without this the only trace would be a status with no explanation.
    if !unstable.is_empty() && !status.is_verified() {
        for reason in &unstable {
            notes.push(format!("flake: {reason}"));
        }
        notes.push(
            "re-run to see whether the result is reproducible, or raise \
             `verification.flake_repeats` to confirm failures automatically"
                .into(),
        );
    }

    let mut receipt = Receipt {
        schema_version: "witdiff.receipt.v1".into(),
        generated_at: Utc::now().to_rfc3339(),
        status,
        repo_root: inspect.repo_root,
        base: base_ref,
        base_commit: Some(base),
        head_commit: inspect.head_commit,
        workspace_fingerprint_before: before,
        workspace_fingerprint_after: after,
        evidence_fresh,
        changed_files: inspect.changed_files,
        changed_test_files: inspect.changed_test_files,
        integrity_findings,
        head_run,
        base_control_run,
        base_run,
        red_green_proven,
        reason,
        notes,
        waivers,
        test_selection,
        effective_test_command,
        spliced_inline_tests,
        refused_inline_tests,
        verification_digest,
        inputs_digest,
        input_manifest: Some(input_manifest),
        signature: None,
        attestation: None,
        trusted_policy: trusted_policy_report,
        mutation,
        coverage,
        environment,
        signing_requested: config.verification.signing_key.is_some(),
    };

    // Finalization: every verdict-affecting rule, including the freshness check
    // above, has now run. Only here is the receipt final enough to sign, so a
    // signature can never describe a status the persisted receipt does not.
    // A signing failure never fails *verification* (ADR-0022): the receipt is
    // still produced, unsigned, and the operator is told.
    if let Some(key_path) = &config.verification.signing_key {
        let resolved = if std::path::Path::new(key_path).is_absolute() {
            std::path::PathBuf::from(key_path)
        } else {
            repo.root().join(key_path)
        };
        match receipt.verification_digest.clone() {
            Some(digest) => {
                match crate::signing::sign_digest(receipt.status.as_str(), &digest, &resolved) {
                    Ok(signed) => receipt.signature = Some(signed),
                    Err(error) => receipt.notes.push(format!(
                        "the receipt could not be signed with `{}`: {error:#}. The receipt is unsigned; a signature proves only that it was not edited after the run",
                        resolved.display()
                    )),
                }
            }
            None => receipt.notes.push(
                "signing was requested but no verification digest could be computed, so the receipt is unsigned"
                    .to_owned(),
            ),
        }
        match crate::signing::attest(&receipt, &resolved) {
            Ok(attested) => receipt.attestation = Some(attested),
            Err(error) => receipt.notes.push(format!(
                "the receipt could not be attested with `{}`: {error:#}. It carries only the legacy status+digest signature, if any.",
                resolved.display()
            )),
        }
    }

    // The finalized document must be internally consistent before it can be
    // persisted or gated on. A violation is a WitDiff bug, not a verdict, so it
    // is a tool error rather than a silent pass or a behavioral failure.
    if let Err(violations) =
        crate::model::validate_receipt(&receipt, crate::model::ValidationMode::Fresh)
    {
        let detail = violations
            .iter()
            .map(|violation| format!("{}: {}", violation.code, violation.detail))
            .collect::<Vec<_>>()
            .join("; ");
        anyhow::bail!("internal receipt invariant violated: {detail}");
    }

    Ok(VerificationResult {
        receipt,
        gate_policy: config.gate.clone(),
        signing_failure_exit_code: config.verification.signing_failure_exit_code,
    })
}

/// A concrete install instruction for a missing program.
///
/// The developer is never left to work out what to do. The hint names the
/// ecosystem's normal installer rather than a WitDiff-chosen version, because
/// the repository is the authority on which version it needs (ADR-0019).
fn install_hint(program: &str, framework: Option<TestFramework>) -> Option<String> {
    let hint = match (framework, program) {
        (Some(TestFramework::Cargo), _) => {
            "install Rust with https://rustup.rs, or run `rustup toolchain install` if a pin is committed"
        }
        (Some(TestFramework::Pytest), _) => {
            "install Python, or run `uv sync` / `pip install -r requirements.txt` to create the project's environment"
        }
        (Some(TestFramework::JavaScript), _) => {
            "install Node.js (https://nodejs.org), or run `npm ci` to install the project's dependencies"
        }
        (Some(TestFramework::Go), _) => {
            "install Go from https://go.dev/dl, or let the toolchain install the version named in go.mod by running `go version`"
        }
        (Some(TestFramework::Java), "mvn") => {
            "this project has no Maven. Use the repository's wrapper (./mvnw) if one is committed, or install Maven from https://maven.apache.org"
        }
        (Some(TestFramework::Java), "gradle") => {
            "this project has no Gradle. Use the repository's wrapper (./gradlew) if one is committed, or install Gradle from https://gradle.org"
        }
        (Some(TestFramework::Java), _) => {
            "install a JDK from https://adoptium.net; the Java analyzer needs a JDK rather than a bare JRE"
        }
        (Some(TestFramework::Ruby), _) => {
            "install Ruby from https://www.ruby-lang.org, then run `bundle install` to install the project's gems"
        }
        (Some(TestFramework::Php), _) => {
            "install PHP from https://www.php.net, then run `composer install` to install the project's dependencies"
        }
        (None, other) => return Some(format!(
            "`{other}` was not found on PATH. Install it, or point verification.test_command at a command that exists."
        )),
    };
    Some(format!("next: {hint}."))
}

/// Whether an error means the program could not be started at all.
///
/// Distinguished from a command that ran and failed: only the former is a
/// missing toolchain, which is a fact about the environment rather than about
/// the change (ADR-0019).
fn is_missing_program_error(error: &anyhow::Error) -> bool {
    for cause in error.chain() {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return io.kind() == std::io::ErrorKind::NotFound
                || io.kind() == std::io::ErrorKind::PermissionDenied;
        }
    }
    false
}

/// Whether a path is build output rather than source.
///
/// Used to keep a staleness report readable. A first build can create hundreds
/// of files under a target directory, and enumerating them buries the one or
/// two source paths that actually matter.
/// Whether every path that moved is build output, and something did move.
///
/// Running the suite writes files. When the *only* thing that appears during a
/// run is build output, the source under verification has not moved and the
/// evidence still describes it — which is what the receipt already claimed in
/// its own note, by calling those paths irrelevant to the verification while
/// failing the gate for them.
///
/// Deliberately false for an empty set: a fingerprint that changed with no
/// attributable path is not explained by "it was only a build", so it stays
/// stale. That is the conservative direction, because an unexplained change is
/// exactly the case freshness exists to catch.
fn is_build_output_only(moved: &[&str]) -> bool {
    !moved.is_empty() && moved.iter().all(|path| is_build_output(path))
}

fn is_build_output(path: &str) -> bool {
    const BUILD_DIRS: [&str; 10] = [
        "target/",
        "node_modules/",
        ".venv/",
        "venv/",
        "__pycache__/",
        "build/",
        "dist/",
        ".mypy_cache/",
        // Composer's dependency directory, the direct analogue of
        // `node_modules/`. Pest additionally writes its result cache *inside*
        // it (`vendor/pestphp/pest/.temp/test-results`), so a green Pest run
        // moves a tracked-looking path and fails the freshness gate on the
        // suite's own scratch files.
        "vendor/",
        // pytest's cache directory. It normally writes its own `.gitignore`,
        // so git never reports it — but when it does, failing a gate over the
        // suite's own cache would be the same mistake as `__pycache__`.
        ".pytest_cache/",
    ];
    let lower = path.to_ascii_lowercase();
    BUILD_DIRS
        .iter()
        .any(|dir| lower.starts_with(dir) || lower.contains(&format!("/{dir}")))
        || lower.ends_with(".pyc")
        // PHPUnit writes this result cache on every run, at the repository root
        // by default. It is generated by the very act of running the suite, so
        // failing a gate over it would report the test run as evidence that the
        // source under verification had moved.
        || lower.ends_with(".phpunit.result.cache")
        || lower.contains(".phpunit.cache/")
}

/// Everything the base experiment produced that the receipt needs.
///
/// A named struct rather than a tuple because the result now carries the run,
/// the tests that could not be transplanted, and the inline modules that were
/// spliced or refused — a tuple of four unrelated types at the call site is
/// where transcription mistakes happen.
struct BaseExperiment {
    result: RunResult,
    blocked_tests: Vec<String>,
    spliced: Vec<SplicedInlineTests>,
    refused: Vec<RefusedInlineTests>,
}

/// Splice inline `#[cfg(test)]` test modules from production files onto the
/// base worktree. See ADR-0010.
///
/// Every precondition is checked before anything is written, and a file that
/// fails one is recorded in `refused` rather than spliced partially. A partial
/// splice would produce a worktree that exists in neither revision, and the
/// resulting red or green would be attributed to a code state that never
/// existed.
#[allow(clippy::too_many_arguments)]
fn splice_inline_tests_into(
    repo: &GitRepo,
    worktree: &std::path::Path,
    base: &str,
    changed_files: &[ChangedFile],
    inline_test_hints: &[String],
    blocked_tests: &mut Vec<String>,
    spliced: &mut Vec<SplicedInlineTests>,
    refused: &mut Vec<RefusedInlineTests>,
) -> Result<()> {
    for path in inline_test_hints {
        let Some(file) = changed_files
            .iter()
            .find(|candidate| &candidate.path == path)
        else {
            continue;
        };
        // A deleted or renamed-away file has no head source to splice from.
        if matches!(file.kind, ChangeKind::Deleted) || file.path_is_lossy {
            continue;
        }
        // A rename whose source was production code is refused by ADR-0007
        // already; splicing it would reintroduce that failure through a
        // different door.
        if file.previous_path.is_some() && !file.previous_is_test {
            blocked_tests.push(file.path.clone());
            continue;
        }

        // The head revision is the working tree, not the `HEAD` commit: the
        // change being verified is usually uncommitted. Reading `HEAD` here
        // would compare the base against itself and find nothing to splice.
        let Some(head_source) = repo.worktree_source(&file.path)? else {
            continue;
        };
        let Some(base_source) = repo.show_file_at(base, &file.path)? else {
            // New in head: there is no base file to splice into, and the whole
            // file is a new-file transplant handled elsewhere.
            continue;
        };

        let outcome = crate::inline::splice_inline_tests(&base_source, &head_source);
        let modules = match outcome {
            crate::inline::SpliceOutcome::NoInlineTestChange => continue,
            crate::inline::SpliceOutcome::Refused(reason) => {
                refused.push(RefusedInlineTests {
                    path: file.path.clone(),
                    reason: reason.as_str().to_owned(),
                    explanation: reason.explanation().to_owned(),
                });
                continue;
            }
            crate::inline::SpliceOutcome::Spliced(source) => source,
        };

        // Production changes elsewhere in the same file are *not* a reason to
        // refuse, and refusing would defeat the feature: fixing a bug and
        // tightening the inline test in one commit is the normal shape of the
        // change. Splicing moves only the test module's bytes, so an outside
        // change is simply left behind at the base revision, which is exactly
        // what the experiment needs. Measured: base production plus a head test
        // module yields a genuine test failure, while a test module that
        // references a head-only production item yields a compile error, which
        // ADR-0003 already classifies as `base_incompatible` rather than a
        // proof.
        //
        // The one thing that must not happen is a *partial* module splice, and
        // `splice_inline_tests` refuses that by construction: it replaces whole
        // module spans or returns a refusal.

        repo.write_into_worktree(worktree, &file.path, &modules)?;
        spliced.push(SplicedInlineTests {
            path: file.path.clone(),
            modules: crate::inline::test_module_identities(&head_source),
        });
    }

    if !spliced.is_empty() {
        spliced.sort_by(|a, b| a.path.cmp(&b.path));
    }
    if !refused.is_empty() {
        refused.sort_by(|a, b| a.path.cmp(&b.path));
    }
    Ok(())
}

/// Collect test-integrity findings for every changed dedicated test.
///
/// Rust test files are compared structurally: the base and head revisions are
/// both parsed and their test/assertion shapes diffed. That is strictly more
/// accurate than reading added and removed lines, because it can tell an
/// assertion that merely moved from one that was deleted.
///
/// The line-oriented analyzer remains the fallback for a file that cannot be
/// parsed as Rust, so a non-Rust or temporarily broken test file still produces
/// findings rather than silently producing none.
/// Read a configured structured report from a run's working directory.
///
/// The report is removed after reading so the next run cannot reuse it. A
/// missing or unreadable report leaves `test_evidence` as `None` (unknown).
fn attach_test_report(
    result: &mut RunResult,
    cwd: &Path,
    config: &crate::config::VerificationConfig,
    framework: TestFramework,
) {
    if let Some(relative) = &config.test_report {
        result.test_evidence = crate::report::collect(&cwd.join(relative), framework);
    }
}

/// Whether a structured report attributes the base failure to unrelated tests.
fn base_failure_is_unrelated(result: &RunResult, changed_test_files: &[String]) -> bool {
    result
        .test_evidence
        .as_ref()
        .and_then(|evidence| crate::report::failures_in_changed_tests(evidence, changed_test_files))
        == Some(false)
}

fn collect_integrity(
    repo: &GitRepo,
    base: &str,
    inspect: &InspectReport,
    config: &Config,
    sandbox: Option<&Sandbox>,
) -> Result<Vec<IntegrityFinding>> {
    let mut findings = Vec::new();

    // A deleted dedicated test is a change to the evidence itself. There is no
    // head file to analyze, so the structural rules cannot see it; report it
    // explicitly and (below) treat it as an incomplete transplant so deleting
    // the only failing test cannot pass as "nothing to prove".
    for file in &inspect.changed_files {
        if file.is_test && matches!(file.kind, ChangeKind::Deleted) {
            findings.push(IntegrityFinding {
                severity: Severity::High,
                path: file.path.clone(),
                line: "0".to_owned(),
                rule: "removed_test_file".to_owned(),
                message: format!("dedicated test file {} was deleted", file.path),
            });
        }
    }

    // Derived once from the project's own test command, so the analysis runs
    // under the interpreter the project tests with (ADR-0016). `None` means
    // the command does not name a Python interpreter, which is reported per
    // file rather than guessed at.
    let python_interpreter = crate::pyanalysis::Interpreter::from_test_command(
        &config.verification.test_command,
        repo.root(),
    )
    .map(|toolchain| toolchain.with_sandbox(sandbox));
    // Same idea for Go (ADR-0017): the toolchain is the one the project tests
    // with, so a repository that can run `go test` can run the analysis.
    let go_toolchain = crate::goanalysis::GoToolchain::from_test_command(
        &config.verification.test_command,
        repo.root(),
    )
    .map(|toolchain| toolchain.with_sandbox(sandbox));
    // Java too (ADR-0018). The JDK ships a parser, so a project that can
    // compile its tests can analyze them.
    //
    // The command is not the only evidence a project is Java. A repository
    // that runs `./mvnw test` through a committed wrapper names no JDK, and
    // one that runs a shell script names no build tool at all — both were
    // reported as having no toolchain, so structural analysis was skipped
    // while the red/green proof held, which is why Java could never reach
    // `Verified`. The changed test files say what the project *is*.
    let java_toolchain = crate::javaanalysis::JavaToolchain::from_test_command(
        &config.verification.test_command,
        repo.root(),
    )
    .or_else(|| {
        let is_java = inspect
            .changed_test_files
            .iter()
            .any(|path| crate::javaanalysis::JavaToolchain::is_java_test_file(path));
        is_java.then(|| crate::javaanalysis::JavaToolchain::new(repo.root()))
    })
    .map(|toolchain| toolchain.with_sandbox(sandbox));
    // Ruby too (ADR-0020). `ripper` ships with the interpreter, so a project
    // that can run its tests can analyze them.
    let ruby_toolchain = crate::rubyanalysis::RubyToolchain::from_test_command(
        &config.verification.test_command,
        repo.root(),
    )
    .map(|toolchain| toolchain.with_sandbox(sandbox));
    // PHP too (ADR-0023). `token_get_all` ships with the interpreter, so a
    // project that can run its tests can analyze them — including a WordPress
    // plugin whose suite is a plain `phpunit` call.
    let php_toolchain = crate::phpanalysis::PhpToolchain::from_test_command(
        &config.verification.test_command,
        repo.root(),
    )
    .map(|toolchain| toolchain.with_sandbox(sandbox));
    // JavaScript too (ADR-0021). The parser comes from the project rather than
    // from the runtime, so the working directory matters.
    let js_toolchain = crate::jsanalysis::JsToolchain::from_test_command(
        &config.verification.test_command,
        repo.root(),
    )
    .map(|toolchain| toolchain.with_sandbox(sandbox));
    for path in &inspect.changed_test_files {
        let tracked = inspect
            .changed_files
            .iter()
            .find(|file| file.path == *path)
            .map(|file| file.tracked)
            .unwrap_or(true);

        // JavaScript and TypeScript test files get structural analysis
        // (ADR-0021). The parser is required from the project, because Node
        // ships none, so a project without one is reported rather than analyzed
        // more weakly.
        if path.ends_with(".js")
            || path.ends_with(".jsx")
            || path.ends_with(".ts")
            || path.ends_with(".tsx")
            || path.ends_with(".mjs")
            || path.ends_with(".cjs")
        {
            if let Some(toolchain) = &js_toolchain {
                let head_path = repo.root().join(path);
                let base_source = if tracked {
                    repo.show_file_at(base, path)?
                } else {
                    None
                };
                findings.extend(crate::jsanalysis::analyze_javascript_test_change(
                    path,
                    toolchain,
                    &head_path,
                    base_source.as_deref(),
                ));
                continue;
            }
            let from_configured = config
                .verification
                .test_command
                .first()
                .cloned()
                .unwrap_or_else(|| "(none)".to_owned());
            findings.push(IntegrityFinding {
                severity: Severity::Info,
                path: path.clone(),
                line: "0".into(),
                rule: "test_source_unparsable".into(),
                message: format!(
                    "this JavaScript test file was not analyzed structurally, because Node was not determined from the configured test command (`{from_configured}`). The red/green proof is unaffected; test-weakening findings are not available for this file."
                ),
            });
            continue;
        }

        // Ruby test files get structural analysis (ADR-0020). Minitest and
        // RSpec declare `assert_equal expected, actual`, so the summary tool
        // swaps the arguments to match the subject-first shared engine.
        if path.ends_with(".rb") {
            if let Some(toolchain) = &ruby_toolchain {
                let head_path = repo.root().join(path);
                let base_source = if tracked {
                    repo.show_file_at(base, path)?
                } else {
                    None
                };
                findings.extend(crate::rubyanalysis::analyze_ruby_test_change(
                    path,
                    toolchain,
                    &head_path,
                    base_source.as_deref(),
                ));
                continue;
            }
            let from_configured = config
                .verification
                .test_command
                .first()
                .cloned()
                .unwrap_or_else(|| "(none)".to_owned());
            findings.push(IntegrityFinding {
                severity: Severity::Info,
                path: path.clone(),
                line: "0".into(),
                rule: "test_source_unparsable".into(),
                message: format!(
                    "this Ruby test file was not analyzed structurally, because a Ruby interpreter could not be determined from the configured test command (`{from_configured}`). The red/green proof is unaffected; test-weakening findings are not available for this file."
                ),
            });
            continue;
        }

        // PHP test files get structural analysis (ADR-0023). PHPUnit declares
        // assertEquals(expected, actual) and Pest writes expect($x)->toBe($y);
        // both name the expectation first, so the summary tool swaps them to
        // the subject-first form the shared engine compares.
        if path.ends_with(".php") {
            if let Some(toolchain) = &php_toolchain {
                let head_path = repo.root().join(path);
                let base_source = if tracked {
                    repo.show_file_at(base, path)?
                } else {
                    None
                };
                findings.extend(crate::phpanalysis::analyze_php_test_change(
                    path,
                    toolchain,
                    &head_path,
                    base_source.as_deref(),
                ));
                continue;
            }
            let from_configured = config
                .verification
                .test_command
                .first()
                .cloned()
                .unwrap_or_else(|| "(none)".to_owned());
            findings.push(IntegrityFinding {
                severity: Severity::Info,
                path: path.clone(),
                line: "0".into(),
                rule: "test_source_unparsable".into(),
                message: format!(
                    "this PHP test file was not analyzed structurally, because a PHP interpreter could not be determined from the configured test command (`{from_configured}`). The red/green proof is unaffected; test-weakening findings are not available for this file."
                ),
            });
            continue;
        }

        // Java test files get structural analysis (ADR-0018). JUnit declares
        // assertEquals(expected, actual), so the summary tool swaps the
        // arguments to match the subject-first form the shared engine uses.
        if path.ends_with(".java") {
            if let Some(toolchain) = &java_toolchain {
                let head_path = repo.root().join(path);
                let base_source = if tracked {
                    repo.show_file_at(base, path)?
                } else {
                    None
                };
                findings.extend(crate::javaanalysis::analyze_java_test_change(
                    path,
                    toolchain,
                    &head_path,
                    base_source.as_deref(),
                ));
                continue;
            }
            let from_configured = config
                .verification
                .test_command
                .first()
                .cloned()
                .unwrap_or_else(|| "(none)".to_owned());
            findings.push(IntegrityFinding {
                severity: Severity::Info,
                path: path.clone(),
                line: "0".into(),
                rule: "test_source_unparsable".into(),
                message: format!(
                    "this Java test file was not analyzed structurally, because a Java toolchain could not be determined from the configured test command (`{from_configured}`). The red/green proof is unaffected; test-weakening findings are not available for this file."
                ),
            });
            continue;
        }

        // Go test files get structural analysis (ADR-0017). Go has no
        // assertion keyword, so the analyzer compares the condition guarding
        // each failure call rather than the failure message.
        if path.ends_with(".go") {
            if let Some(toolchain) = &go_toolchain {
                let head_path = repo.root().join(path);
                let base_source = if tracked {
                    repo.show_file_at(base, path)?
                } else {
                    None
                };
                findings.extend(crate::goanalysis::analyze_go_test_change(
                    path,
                    toolchain,
                    &head_path,
                    base_source.as_deref(),
                ));
                continue;
            }
            let from_configured = config
                .verification
                .test_command
                .first()
                .cloned()
                .unwrap_or_else(|| "(none)".to_owned());
            findings.push(IntegrityFinding {
                severity: Severity::Info,
                path: path.clone(),
                line: "0".into(),
                rule: "test_source_unparsable".into(),
                message: format!(
                    "this Go test file was not analyzed structurally, because the Go toolchain could not be determined from the configured test command (`{from_configured}`). The red/green proof is unaffected; test-weakening findings are not available for this file."
                ),
            });
            continue;
        }

        // Python test files get structural analysis too (ADR-0016), using the
        // interpreter the project's own test command names. This is what closes
        // the gap the support matrix recorded: measured, a test weakened from
        // `assert is_even(3)` to `assert True` was previously reported
        // `verified` with zero integrity findings.
        if path.ends_with(".py") {
            if let Some(interpreter) = &python_interpreter {
                let head_path = repo.root().join(path);
                let base_source = if tracked {
                    repo.show_file_at(base, path)?
                } else {
                    None
                };
                findings.extend(crate::pyanalysis::analyze_python_test_change(
                    path,
                    interpreter,
                    &head_path,
                    base_source.as_deref(),
                ));
                continue;
            }
            // No Python interpreter could be determined from the test command,
            // so the file cannot be analyzed structurally. Say so rather than
            // falling through to a fallback that matches Rust syntax only and
            // would silently produce nothing.
            let from_configured = config
                .verification
                .test_command
                .first()
                .cloned()
                .unwrap_or_else(|| "(none)".to_owned());
            findings.push(IntegrityFinding {
                severity: Severity::Info,
                path: path.clone(),
                line: "0".into(),
                rule: "test_source_unparsable".into(),
                message: format!(
                    "this Python test file was not analyzed structurally, because no Python interpreter could be determined from the configured test command (`{from_configured}`). The red/green proof is unaffected; test-weakening findings are not available for this file."
                ),
            });
            continue;
        }

        if path.ends_with(".rs") {
            let head_source = fs::read_to_string(repo.root().join(path))
                .with_context(|| format!("failed reading test {path}"))?;
            let base_source = if tracked {
                repo.show_file_at(base, path)?
            } else {
                None
            };

            let structural = analyze_rust_test_change(path, base_source.as_deref(), &head_source);
            let parsed = !structural
                .iter()
                .any(|finding| finding.rule == "test_source_unparsable");

            if parsed {
                findings.extend(structural);
                continue;
            }

            // The structural pass could not read the file, so fall back to the
            // line-oriented rules. Both sets are kept: the structural pass may
            // still have produced additive findings that remain valid.
            findings.extend(structural);
            let diff = if tracked {
                repo.diff_text_for_path(base, path)?
            } else {
                head_source
                    .lines()
                    .map(|line| format!("+{line}\n"))
                    .collect()
            };
            findings.extend(analyze_test_diff(path, &diff));
            continue;
        }

        let diff = if tracked {
            repo.diff_text_for_path(base, path)?
        } else {
            let content = fs::read_to_string(repo.root().join(path))
                .with_context(|| format!("failed reading untracked test {path}"))?;
            content.lines().map(|line| format!("+{line}\n")).collect()
        };
        findings.extend(analyze_test_diff(path, &diff));
    }
    Ok(findings)
}

pub fn write_receipt(
    repo_root: &std::path::Path,
    receipt: &Receipt,
    output: Option<PathBuf>,
) -> Result<(PathBuf, Option<String>)> {
    let path = output.unwrap_or_else(|| repo_root.join(".witdiff").join("receipt.json"));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed creating receipt directory {}", parent.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(receipt).context("failed serializing receipt")?;
    fs::write(&path, bytes).with_context(|| format!("failed writing {}", path.display()))?;

    // Only after the receipt is on disk: recording a receipt that was never
    // written would make the chain claim something a consumer cannot hold.
    let problem = match receipt.verification_digest.as_deref() {
        Some(digest) => match crate::provenance::append(repo_root, digest) {
            Ok(_entry) => None,
            Err(error) => Some(format!(
                "the receipt was written but could not be added to the provenance chain: {error:#}"
            )),
        },
        // No digest, so nothing to chain on. Already noted by the digest step.
        None => None,
    };
    Ok((path, problem))
}

#[cfg(test)]
mod staleness_tests {
    use super::{is_build_output, is_build_output_only};

    /// Build output must be grouped rather than enumerated: a first build can
    /// touch hundreds of paths, and listing them buries the source change that
    /// actually made the evidence stale.
    #[test]
    fn build_output_is_recognized() {
        for path in [
            "target/debug/deps/libfoo.rlib",
            "crates/x/target/debug/foo",
            "node_modules/left-pad/index.js",
            ".venv/lib/python3.11/site-packages/x.py",
            "src/__pycache__/mod.cpython-311.pyc",
            "dist/bundle.js",
            "src/thing.pyc",
            // PHPUnit writes this on every run, at the repository root unless
            // told otherwise. Measured: a PHP verification failed its freshness
            // gate on the cache its own suite had just written.
            ".phpunit.result.cache",
            ".phpunit.cache/test-results/x",
            // Pest writes its results inside Composer's dependency directory.
            "vendor/pestphp/pest/.temp/test-results",
        ] {
            assert!(is_build_output(path), "{path} should count as build output");
        }
    }

    /// A source file must never be forgiven as build output, even when it sits
    /// beside artifacts that are.
    #[test]
    fn source_is_not_build_output() {
        for path in ["src/Calc.php", "tests/CalcTest.php", "src/main.rs"] {
            assert!(!is_build_output(path), "{path} is source, not build output");
        }
    }

    /// The case CI hit: a Python run whose interpreter writes bytecode leaves
    /// `__pycache__` behind, and nothing gitignored it. Every moved path was
    /// build output, so the source under verification had not moved — yet the
    /// gate failed on it while the receipt's own note called those paths
    /// irrelevant to the verification.
    #[test]
    fn a_run_that_only_produced_build_output_is_not_stale() {
        let moved = [
            "tests/__pycache__/test_existing.cpython-312.pyc",
            "tests/__pycache__/test_regression.cpython-312.pyc",
            ".pytest_cache/CACHEDIR.TAG",
            ".pytest_cache/v/cache/nodeids",
            ".pytest_cache/v/cache/lastfailed",
        ];
        assert!(
            moved.iter().all(|path| is_build_output(path)),
            "every one of these must classify as build output"
        );
        assert!(
            is_build_output_only(&moved),
            "a workspace whose only movement is build output must remain fresh"
        );
    }

    /// The conservative direction: no attributable path means the change is
    /// unexplained, and unexplained is what freshness exists to catch. Calling
    /// it "only a build" would forgive a fingerprint change nobody can attribute.
    #[test]
    fn an_unattributed_change_is_not_forgiven_as_build_output() {
        assert!(!is_build_output_only(&[]), "an empty set explains nothing");
    }

    /// One source file among the build output keeps the whole change stale, or
    /// a real edit would hide behind the artifacts a build always makes.
    #[test]
    fn one_moved_source_file_keeps_the_evidence_stale() {
        let moved = ["tests/__pycache__/test.cpython-312.pyc", "src/lib.rs"];
        assert!(!is_build_output_only(&moved));
    }

    /// The dangerous direction: a source file must never be mistaken for build
    /// output, or a real change would be collapsed into a count and hidden.
    #[test]
    fn source_files_are_not_build_output() {
        for path in [
            "src/lib.rs",
            "tests/add.rs",
            "Cargo.lock",
            "Cargo.toml",
            "generated.txt",
            "src/targeting.rs",
            "package.json",
        ] {
            assert!(
                !is_build_output(path),
                "{path} must be reported as a source-level change, not collapsed"
            );
        }
    }
}
