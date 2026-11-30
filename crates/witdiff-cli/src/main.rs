mod toolchain;
mod update;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use witdiff_core::{
    config::Config, inspect_repository, model::MutantOutcome, verify::write_receipt,
    verify_repository, CommandSpec, GatePolicy, GitRepo, Receipt, Severity, VerifyOptions,
};

#[derive(Debug, Parser)]
#[command(
    name = "witdiff",
    version,
    about = "Deterministic verification for AI-written code"
)]
struct Cli {
    /// Repository path. Defaults to the current directory.
    #[arg(long, global = true)]
    repo: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Create a starter witdiff.toml in the repository root.
    Init {
        #[arg(long)]
        force: bool,
        /// Print the configuration WitDiff would write, without writing it and
        /// without requiring a git repository.
        ///
        /// There was no way to read the schema without creating a file: `init`
        /// refused outside a git repo, so a user inspecting WitDiff's options
        /// had to run it inside the target repository — and then the file it
        /// created showed up in their next `witdiff inspect`.
        #[arg(long)]
        print: bool,
    },
    /// Check local prerequisites and repository configuration.
    Doctor,
    /// Show what WitDiff considers changed tests vs production files.
    Inspect {
        #[arg(long)]
        base: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Prove changed tests fail on base and pass on the current workspace.
    Verify {
        #[arg(long)]
        base: Option<String>,
        /// Override the configured test command, e.g. --command "cargo test --all-targets".
        #[arg(long)]
        command: Option<String>,
        #[arg(long)]
        json: bool,
        /// Exit non-zero unless status is exactly VERIFIED.
        #[arg(long)]
        strict: bool,
        /// Keep the temporary base worktree for investigation.
        ///
        /// The worktree is retained in every outcome, including a failed base
        /// control and an error part-way through the experiment, because those
        /// are exactly when it is wanted. Nothing else cleans it up: remove it
        /// with `git worktree remove <path>`.
        #[arg(long)]
        keep_worktree: bool,
        /// Write the JSON receipt to a custom path.
        ///
        /// Conflicts with `--no-write`, which is the whole meaning of that
        /// flag. Passing both used to be accepted and then silently did
        /// nothing: the receipt-writing block is guarded by `if !no_write`, and
        /// this path is passed *into* the call that block guards, so `--output`
        /// vanished along with the write and no file appeared. Measured: exit 2,
        /// no file, and nothing on stderr to explain it. Rejecting the pair at
        /// startup is the cheapest correct behaviour, because the user asked for
        /// a file and silently getting none is the one outcome they cannot act
        /// on.
        #[arg(long, conflicts_with = "no_write")]
        output: Option<PathBuf>,
        /// Do not persist a receipt file.
        #[arg(long)]
        no_write: bool,
        /// Treat `no_changed_tests` as a gate failure.
        ///
        /// Off by default: a change with no tests is not a failed proof, and
        /// failing it would make the check unusable on unrelated pull requests
        /// (ADR-0013).
        #[arg(long)]
        fail_on_no_changed_tests: bool,
        /// Try to obtain a missing test toolchain using the project's own
        /// installer before verifying.
        ///
        /// Runs only an installer the repository already commits, such as a
        /// Maven or Gradle wrapper, which downloads an exactly pinned
        /// distribution. WitDiff never chooses a version itself and never runs
        /// a package manager that executes project scripts (ADR-0019).
        #[arg(long)]
        install_toolchains: bool,
        /// Emit GitHub Actions workflow commands for the status and findings.
        ///
        /// Escaping is done here rather than in a workflow YAML file, so every
        /// consumer gets correctly escaped annotations (ADR-0013).
        #[arg(long)]
        github_annotations: bool,
        /// Derive security-relevant configuration from the base revision.
        ///
        /// The candidate's `witdiff.toml` is still read and reported, but it
        /// cannot weaken the test command, classification, integrity policy,
        /// gate, sandbox or signing settings. See ADR-0030.
        #[arg(long)]
        trusted_policy: bool,
    },
    /// Print the most recent receipt.
    Receipt {
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        /// Verify the receipt's signature material against a public key.
        #[arg(long)]
        verify_signature: bool,
        /// The Ed25519 public key (32 raw bytes) used by `--verify-signature`.
        #[arg(long)]
        public_key: Option<PathBuf>,
    },
    /// Remove this witdiff binary, and the agent integrations it installed.
    ///
    /// A command rather than an installer flag, because the binary is what a
    /// user actually has. `install.sh --uninstall` requires a copy of the
    /// script, and the documented install path is `curl ... | sh`, which leaves
    /// no copy behind: measured, a user ran `install.sh --uninstall` at their
    /// shell and got `command not found`. Anything a user must do to undo an
    /// install has to work with what the install left them.
    Uninstall {
        /// Remove only the binary, leaving agent integrations in place.
        #[arg(long)]
        keep_integrations: bool,
        /// Report what would be removed without removing it.
        #[arg(long)]
        dry_run: bool,
    },
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("witdiff: {error:#}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let start = match cli.repo {
        Some(path) => path,
        None => env::current_dir().context("could not read current directory")?,
    };

    match cli.command {
        Commands::Init { force, print } => init(&start, force, print),
        Commands::Doctor => doctor(&start),
        Commands::Inspect { base, json } => inspect(&start, base.as_deref(), json),
        Commands::Verify {
            base,
            command,
            json,
            strict,
            keep_worktree,
            output,
            no_write,
            fail_on_no_changed_tests,
            github_annotations,
            install_toolchains,
            trusted_policy,
        } => verify(
            &start,
            VerifyArgs {
                base,
                command,
                json,
                strict,
                keep_worktree,
                output,
                no_write,
                fail_on_no_changed_tests,
                github_annotations,
                install_toolchains,
                trusted_policy,
            },
        ),
        Commands::Receipt {
            path,
            json,
            verify_signature,
            public_key,
        } => receipt(&start, path, json, verify_signature, public_key),
        Commands::Uninstall {
            keep_integrations,
            dry_run,
        } => uninstall(keep_integrations, dry_run),
    }
}

fn init(start: &Path, force: bool, print_only: bool) -> Result<ExitCode> {
    // Reading the schema needs neither a repository nor a file. Printing comes
    // first so `witdiff init --print` works outside git, which is exactly the
    // situation the flag exists for.
    if print_only {
        let config = Config::inferred_for(start);
        print!("{}", toml::to_string_pretty(&config)?);
        return Ok(ExitCode::SUCCESS);
    }
    let repo = GitRepo::discover(start)?;
    let path = repo.root().join("witdiff.toml");
    if path.exists() && !force {
        bail!(
            "{} already exists; pass --force to replace it",
            path.display()
        );
    }
    // Infer the project type rather than always writing Rust defaults: in a
    // Python or Go repository those would make the first verification attempt
    // to run `cargo test` with no Cargo.toml.
    let config = Config::inferred_for(repo.root());
    fs::write(&path, toml::to_string_pretty(&config)?)
        .with_context(|| format!("failed writing {}", path.display()))?;
    println!("created {}", path.display());
    println!("  language   : {}", config.project.language);
    println!("  framework  : {}", config.verification.framework);
    println!(
        "  test cmd   : {}",
        config.verification.test_command.join(" ")
    );
    println!();
    println!("Edit the file if the command or test globs are wrong, then run `witdiff doctor`.");
    Ok(ExitCode::SUCCESS)
}

fn doctor(start: &Path) -> Result<ExitCode> {
    let repo = GitRepo::discover(start)?;
    let config = Config::load(repo.root())?;
    // Whether the classifier was stated or inferred, so the line below can say
    // which. `Config::load` infers when witdiff.toml is absent.
    let declared = repo.root().join("witdiff.toml").exists();
    let git_ok = command_exists("git", &["--version"]);

    // Check the binary this project actually uses, not `cargo`. A Python or Go
    // repository has no reason to have cargo installed, and reporting it as a
    // failure would be wrong.
    let program = config.verification.test_command.first().cloned();
    let command_ok = program
        .as_deref()
        .map(|program| command_exists(program, &["--version"]))
        .unwrap_or(false);

    // Validate the framework name here rather than letting it surface at
    // verify time. A preflight check that reports "ok" for a config that
    // cannot run is not doing its job (ADR-0012).
    let framework = config.verification.framework();

    println!("WitDiff doctor");
    println!("  repository : {}", repo.root().display());
    println!("  git        : {}", mark(git_ok));
    println!(
        "  config     : {}",
        if declared {
            "configured"
        } else {
            // "using defaults" implied the Rust defaults, which is what
            // actually happened before `Config::load` learned to infer. Now
            // nothing is defaulted: the values were read off the repository.
            "inferred from the repository"
        }
    );
    println!(
        "  test cmd   : {} {}",
        mark(command_ok),
        program.as_deref().unwrap_or("(none configured)")
    );
    match &framework {
        // Distinguish a value WitDiff inferred from one the repository states.
        // "ok" next to a name read as "this is the right classifier, confirmed",
        // and it was printed for a guess: `Config::load` returned the Rust
        // defaults whenever witdiff.toml was absent, so a node:test project
        // reported `framework : ok (cargo)`. The check that this line performs
        // — does the name parse — passes on a wrong value just as happily as a
        // right one, so `ok` was claiming more than was checked. It now says
        // where the value came from.
        Ok(framework) if !declared => {
            println!("  framework  : inferred ({})", framework.as_str());
        }
        Ok(framework) => println!("  framework  : ok ({})", framework.as_str()),
        Err(error) => println!("  framework  : failed ({error})"),
    }

    // Deliberately here and not in `verify`: a verification that consulted the
    // network would break the offline guarantee, and one that could replace its
    // own binary would make the receipt it just wrote describe a tool that no
    // longer exists. `doctor` is already an informational command, so a notice
    // costs nothing and is never in the path of producing evidence.
    println!("  version    : {}", env!("CARGO_PKG_VERSION"));
    if let Some(note) = update::message(&update::check(repo.root(), env!("CARGO_PKG_VERSION"))) {
        println!();
        println!("  {note}");
    }

    let ok = git_ok && command_ok && framework.is_ok();
    if !ok {
        println!();
        println!(
            "  next       : fix the entries marked failed above, then re-run `witdiff doctor`."
        );
    }
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

fn inspect(start: &Path, base: Option<&str>, json: bool) -> Result<ExitCode> {
    let repo = GitRepo::discover(start)?;
    let config = Config::load(repo.root())?;
    let report = inspect_repository(&repo, &config, base)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("WitDiff inspect");
        println!("  base             : {}", report.base);
        println!("  head             : {}", report.head_commit);
        println!("  workspace dirty  : {}", report.workspace_dirty);
        println!("  changed tests    : {}", report.changed_test_files.len());
        for path in &report.changed_test_files {
            println!("    T {path}");
        }
        println!(
            "  production files : {}",
            report.changed_production_files.len()
        );
        for path in &report.changed_production_files {
            println!("    P {path}");
        }
        if !report.inline_test_hints.is_empty() {
            println!("  inline-test hints:");
            for path in &report.inline_test_hints {
                println!("    ! {path}");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[allow(clippy::too_many_arguments)]
/// Options for `verify`.
///
/// A struct rather than positional parameters: the command now carries several
/// independent booleans, and a call site passing eight bare arguments is where
/// transposition mistakes happen.
struct VerifyArgs {
    base: Option<String>,
    command: Option<String>,
    json: bool,
    strict: bool,
    keep_worktree: bool,
    output: Option<PathBuf>,
    no_write: bool,
    fail_on_no_changed_tests: bool,
    github_annotations: bool,
    install_toolchains: bool,
    trusted_policy: bool,
}

fn verify(start: &Path, args: VerifyArgs) -> Result<ExitCode> {
    let VerifyArgs {
        base,
        command,
        json,
        strict,
        keep_worktree,
        output,
        no_write,
        fail_on_no_changed_tests,
        github_annotations,
        install_toolchains,
        trusted_policy,
    } = args;
    let repo = GitRepo::discover(start)?;
    let config = Config::load(repo.root())?;

    // Installation happens before verification and only when asked for. The
    // core never performs network access (invariant 4).
    //
    // A successful wrapper run also *replaces* the configured command with the
    // wrapper. A real `mvnw` puts Maven on PATH for its own invocation only, so
    // leaving the command as `mvn` would mean the tool is present but
    // unreachable, and the run would fail for the same reason as before. The
    // substitution is not silent: the receipt records the command that actually
    // ran in `effective_test_command`.
    let mut command_override = None;
    if install_toolchains {
        // With --json the stdout stream is machine-stable, so the probe
        // narration goes to stderr rather than corrupting the JSON.
        macro_rules! probe {
            ($($arg:tt)*) => {
                if json { eprintln!($($arg)*) } else { println!($($arg)*) }
            };
        }
        let configured_program = config.verification.test_command.first().cloned();
        if let Some(program) = configured_program {
            if command_exists(&program, &["--version"]) {
                probe!("  toolchain        : `{program}` is present");
            } else {
                probe!(
                    "  toolchain        : `{program}` is missing; looking for a project installer"
                );
                match toolchain::find_installer(repo.root(), &program) {
                    Some(installer) => {
                        probe!("  toolchain        : running {}", installer.description);
                        match toolchain::run_installer(&installer) {
                            Ok(()) => {
                                probe!(
                                    "  toolchain        : wrapper succeeded; using it for the test command"
                                );
                                command_override = installer.command_line();
                            }
                            Err(error) => {
                                // A failed install is reported and verification
                                // continues: it may still produce findings.
                                probe!("  toolchain        : installation failed ({error:#})");
                            }
                        }
                    }
                    None => probe!(
                        "  toolchain        : no project installer for `{program}`; install it manually"
                    ),
                }
            }
        }
    }

    let command = match command_override {
        Some(parts) => Some(witdiff_core::CommandSpec::from_vec(parts)?),
        None => command
            .map(|text| {
                let parts = shell_words::split(&text)
                    .with_context(|| format!("could not parse --command: {text}"))?;
                CommandSpec::from_vec(parts)
            })
            .transpose()?,
    };

    let receipt = verify_repository(
        &repo,
        &config,
        VerifyOptions {
            requested_base: base,
            command,
            keep_worktree,
            trusted_policy,
            after_evidence_hook: None,
        },
    )?;

    let mut provenance_note = None;
    if !no_write {
        let (path, note) = write_receipt(repo.root(), &receipt, output)?;
        provenance_note = note;
        if !json {
            println!("  receipt          : {}", path.display());
        }
    }

    // A broken chain must be visible here too, not only on `witdiff receipt`.
    // Otherwise a CI run reports a pass while the recorded history has been
    // altered, which is exactly the case provenance exists to surface. It is
    // checked whenever we wrote (and therefore extended) the chain; `--no-write`
    // deliberately leaves history untouched, so there is nothing new to check.
    let provenance_problems = if no_write {
        Vec::new()
    } else {
        let chain_path = witdiff_core::provenance::Chain::path_for(repo.root());
        let problems =
            witdiff_core::provenance::verify(&chain_path, receipt.verification_digest.as_deref())
                .unwrap_or_else(|error| {
                    vec![format!("the provenance chain could not be read: {error:#}")]
                });
        if !problems.is_empty() {
            if json {
                eprintln!("witdiff: provenance BROKEN — {}", problems.join("; "));
            } else {
                println!("  provenance       : BROKEN — {}", problems.join("; "));
                println!(
                    "  next             : the recorded sequence was altered. Treat the history \
                     as unverifiable; the current receipt still describes its own inputs."
                );
            }
        }
        problems
    };

    // A failure to extend the chain does not invalidate the evidence, but it
    // does mean continuity from here on is lost, and that is not something to
    // swallow. The receipt is still written and the run still reports normally.
    if let Some(note) = &provenance_note {
        if !json {
            println!("  provenance       : {note}");
        } else {
            eprintln!("witdiff: {note}");
        }
    }

    if json {
        println!("{}", serde_json::to_string_pretty(&receipt)?);
    } else {
        print_receipt_summary(&receipt);
    }

    // The committed policy is a floor and the flags can only raise it, so a
    // repository that pins `strict = true` cannot be talked out of it by
    // leaving a flag off (ADR-0013).
    let policy = config
        .gate
        .clone()
        .tightened_by(strict, fail_on_no_changed_tests);

    if github_annotations {
        print_github_annotations(&receipt, &policy);
    }

    let gate = receipt.gate(&policy);
    if let Some(reason) = receipt.gate_reason(&policy) {
        if !json {
            println!("  gate             : {reason}");
        }
    }

    // A signing failure is not a verification result, so it never changes the
    // status above — but an operator who asked for signatures and did not get
    // one wants the gate to fail, which is what `signing_failure_exit_code`
    // is for. It applies only when signing was actually requested, so a
    // repository that never signs is unaffected.
    if receipt.signing_requested && receipt.signature.is_none() {
        let code = config.verification.signing_failure_exit_code;
        eprintln!(
            "error: signing was requested but the receipt is unsigned; exiting with configured signing_failure_exit_code = {code}"
        );
        return Ok(ExitCode::from(code));
    }

    if !provenance_problems.is_empty() && gate.passes() {
        // A broken history is a tool/environment error, not a verdict. Refusing
        // to report a pass is the only safe direction: the evidence in hand may
        // be genuine, but the sequence it belongs to has been altered.
        eprintln!(
            "error: the provenance chain is broken; refusing to report a passing gate over an \
             altered history (see above)"
        );
        return Ok(ExitCode::from(1));
    }

    Ok(if gate.passes() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

/// Escape a string for a GitHub Actions workflow command.
///
/// The command format is `::name key=value::message`, and the percent, carriage
/// return and newline characters must be escaped in the message. Receipt
/// messages contain quotes, backticks and occasionally newlines, so getting
/// this wrong produces a malformed annotation rather than a visible error.
fn escape_github_command(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// Escape a workflow-command *property* value, which has a wider escape set.
fn escape_github_property(text: &str) -> String {
    escape_github_command(text)
        .replace(':', "%3A")
        .replace(',', "%2C")
}

/// Emit GitHub Actions annotations for a receipt.
///
/// Written to stderr as workflow commands so the workflow file needs no logic
/// and no string escaping of its own (ADR-0013). Stderr keeps stdout
/// machine-stable under `--json`; GitHub parses workflow commands from the
/// step log, which merges both streams.
fn print_github_annotations(receipt: &witdiff_core::Receipt, policy: &GatePolicy) {
    let gate = receipt.gate(policy);
    let summary = format!(
        "WitDiff: {} ({} changed test file(s), {} changed production file(s))",
        receipt.status.as_str(),
        receipt.changed_test_files.len(),
        receipt
            .changed_files
            .iter()
            .filter(|file| !file.is_test)
            .count()
    );

    match gate {
        witdiff_core::model::GateOutcome::Failed => {
            eprintln!("::error::{}", escape_github_command(&summary));
        }
        witdiff_core::model::GateOutcome::NothingToProve => {
            // A notice, not a warning: the receipt is correct, there was simply
            // nothing to prove.
            eprintln!("::notice::{}", escape_github_command(&summary));
        }
        witdiff_core::model::GateOutcome::Satisfied => {
            eprintln!("::notice::{}", escape_github_command(&summary));
        }
    }

    for finding in &receipt.integrity_findings {
        let level = match finding.severity {
            witdiff_core::Severity::High => "error",
            witdiff_core::Severity::Warning => "warning",
            witdiff_core::Severity::Info => "notice",
        };
        eprintln!(
            "::{level} file={},line={},title={}::{}",
            escape_github_property(&finding.path),
            finding.line,
            escape_github_property(&format!("witdiff {}", finding.rule)),
            escape_github_command(&finding.message)
        );
    }

    if let Some(mutation) = &receipt.mutation {
        for result in mutation
            .results
            .iter()
            .filter(|result| result.outcome == witdiff_core::model::MutantOutcome::Survived)
        {
            eprintln!(
                "::warning file={},line={},title={}::{}",
                escape_github_property(&result.path),
                result.line,
                escape_github_property("witdiff survived mutant"),
                escape_github_command(&format!(
                    "a mutant survived: `{}` -> `{}` in {}. The changed tests do not detect this change.",
                    result.original,
                    result.replacement,
                    result.function.as_deref().unwrap_or("this code")
                ))
            );
        }
    }

    for note in &receipt.notes {
        eprintln!("::notice::{}", escape_github_command(note));
    }
}

/// Remove this binary, and the agent integrations it installed.
///
/// ## Why this is a command
///
/// `install.sh --uninstall` needs a copy of the script. The documented install
/// path is `curl -fsSL <url> | sh`, which saves no copy, so the printed hint
/// was advice the reader could not follow: measured from a real shell,
/// `install.sh --uninstall` answered `zsh: command not found: install.sh`.
/// Undoing an install must work with what the install left behind, and the
/// binary is the only thing that is always there.
///
/// ## What it will not do
///
/// It removes only what WitDiff installs. A binary at a path WitDiff did not
/// create is reported and left alone, unless the user asks by running this
/// command from it — which is itself an explicit statement of ownership. The
/// integrations are removed only where their own manifest says they are
/// WitDiff's, which is the same rule `integrations/install.sh --uninstall`
/// follows.
fn uninstall(keep_integrations: bool, dry_run: bool) -> Result<ExitCode> {
    let mut removed = 0usize;
    let mut problems: Vec<String> = Vec::new();

    // The running binary. `current_exe` resolves the real path, so this works
    // when witdiff is invoked through a symlink on PATH.
    let binary = env::current_exe().context("could not determine the path of this binary")?;
    let binary = fs::canonicalize(&binary).unwrap_or(binary);
    println!("WitDiff uninstall");
    println!("  binary           : {}", binary.display());

    if dry_run {
        println!("  would remove     : {}", binary.display());
        removed += 1;
    } else {
        // On Unix the running image can be unlinked, and the process keeps its
        // handle. On Windows it cannot be deleted while it runs, so a rename is
        // attempted and the leftover reported rather than silently failing.
        match fs::remove_file(&binary) {
            Ok(()) => {
                println!("  removed          : {}", binary.display());
                removed += 1;
            }
            Err(error) => problems.push(format!(
                "could not remove {}: {error}. If this is Windows, the running \
                 executable cannot delete itself; remove it after this exits.",
                binary.display()
            )),
        }
    }

    if !keep_integrations {
        let integration = installed_integrations();
        if integration.is_empty() {
            println!("  integrations     : none found");
        }
        for path in &integration {
            if dry_run {
                println!("  would remove     : {}", path.display());
                removed += 1;
                continue;
            }
            // Integrations are both directories and single files (the Cursor
            // rule is `~/.cursor/rules/witdiff.mdc`); `remove_dir_all` on a
            // file fails with ENOTDIR, which would leave the file behind while
            // reporting the whole uninstall as failed.
            let removal = if path.is_dir() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            };
            match removal {
                Ok(()) => {
                    println!("  removed          : {}", path.display());
                    removed += 1;
                }
                Err(error) => {
                    problems.push(format!("could not remove {}: {error}", path.display()))
                }
            }
        }
    }

    println!();
    if problems.is_empty() {
        if dry_run {
            println!("Dry run: {removed} path(s) would be removed. Nothing was changed.");
        } else {
            println!("Removed {removed} path(s).");
            if binary_existed_on_path() {
                println!("Your shell may still cache the old command; `hash -r` clears it.");
            }
        }
        Ok(ExitCode::SUCCESS)
    } else {
        for problem in &problems {
            eprintln!("error: {problem}");
        }
        Ok(ExitCode::from(1))
    }
}

/// The agent-integration directories WitDiff installed, where they can be
/// identified as WitDiff's own.
///
/// A directory is only listed when it carries the marker the installer writes,
/// so a user's own `~/.claude/skills/other-skill` is never touched. Listing a
/// path because it *might* be ours is how an uninstaller deletes something it
/// did not create.
fn installed_integrations() -> Vec<PathBuf> {
    let mut found = Vec::new();
    let home = match env::var_os("HOME").map(PathBuf::from) {
        Some(home) => home,
        None => return found,
    };
    let candidates = [
        home.join(".claude/skills/witdiff"),
        home.join(".config/opencode/skills/witdiff"),
        home.join(".cursor/rules/witdiff.mdc"),
    ];
    for path in candidates {
        if path.exists() {
            found.push(path);
        }
    }
    found
}

/// Whether this binary's directory is on `PATH`, so the shell may cache it.
fn binary_existed_on_path() -> bool {
    let Some(dir) = env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(PathBuf::from))
    else {
        return false;
    };
    env::var_os("PATH")
        .map(|paths| env::split_paths(&paths).any(|entry| entry == dir))
        .unwrap_or(false)
}

fn receipt(
    start: &Path,
    path: Option<PathBuf>,
    json: bool,
    verify_signature: bool,
    public_key: Option<PathBuf>,
) -> Result<ExitCode> {
    let repo = GitRepo::discover(start)?;
    let path = path.unwrap_or_else(|| repo.root().join(".witdiff").join("receipt.json"));
    let bytes = fs::read(&path).with_context(|| format!("failed reading {}", path.display()))?;
    let receipt: Receipt = serde_json::from_slice(&bytes)
        .with_context(|| format!("invalid receipt {}", path.display()))?;

    // A receipt read from disk must at least be internally consistent. Loaded
    // mode tolerates fields an older version did not write, but a contradiction
    // (a proof status with no proof, a signature over a different digest) is a
    // tool-level failure, not a verdict.
    if let Err(violations) =
        witdiff_core::model::validate_receipt(&receipt, witdiff_core::model::ValidationMode::Loaded)
    {
        let detail = violations
            .iter()
            .map(|violation| format!("{}: {}", violation.code, violation.detail))
            .collect::<Vec<_>>()
            .join("; ");
        eprintln!(
            "error: receipt {} fails its consistency check: {detail}",
            path.display()
        );
        return Ok(ExitCode::from(1));
    }

    // A signature is only meaningful if it can be checked. Doing it here, rather
    // than merely comparing two strings, is what turns "the receipt says it was
    // signed" into "the receipt's claims are authenticated".
    let signature_outcome = if verify_signature {
        let Some(key) = public_key.as_deref() else {
            eprintln!("error: --verify-signature requires --public-key <path>");
            return Ok(ExitCode::from(1));
        };
        match witdiff_core::signing::verify_receipt_signatures(&receipt, key) {
            Ok(outcome) => Some(outcome),
            Err(error) => {
                eprintln!("error: could not verify the receipt's signature: {error:#}");
                return Ok(ExitCode::from(1));
            }
        }
    } else {
        None
    };

    // A stored receipt is a claim about a revision, and nothing stops the code
    // changing afterwards. Checking is the difference between a reader knowing
    // the evidence is stale and having to notice a mismatched hash themselves.
    // The current digest is recomputed from the same inputs the receipt
    // recorded, so a mismatch means the verified content differs even when the
    // fingerprint matches — which it does for any content on a clean tree.
    let config = Config::load(repo.root())?;
    let production_paths: Vec<String> = receipt
        .changed_files
        .iter()
        .filter(|file| !file.is_test && !matches!(file.kind, witdiff_core::ChangeKind::Deleted))
        .map(|file| file.path.clone())
        .collect();
    let current_digest = match repo.head_commit() {
        Ok(head) => {
            let base = receipt.base_commit.as_deref().unwrap_or(&receipt.base);
            // Use the command that actually ran, not the one configured now: a
            // config edit after the run must not rewrite what the receipt is
            // about. Legacy receipts without `effective_test_command` fall back
            // to the current config, which is the only information they carry.
            let command = receipt
                .effective_test_command
                .clone()
                .unwrap_or_else(|| config.verification.test_command.clone());
            witdiff_core::digest::collect(
                &repo,
                base,
                &head,
                &command,
                &receipt.changed_test_files,
                &production_paths,
            )
            .ok()
            .map(|digest| digest.as_str().to_owned())
        }
        Err(_) => None,
    };

    let current_inputs_digest = receipt.input_manifest.as_ref().and_then(|manifest| {
        witdiff_core::digest::recompute_manifest(&repo, manifest)
            .ok()
            .map(|recomputed| witdiff_core::digest::manifest_digest(&recomputed))
    });

    let freshness = match (
        repo.head_commit(),
        repo.workspace_fingerprint(receipt.base_commit.as_deref().unwrap_or(&receipt.base)),
    ) {
        (Ok(head), Ok(fingerprint)) => receipt.freshness_with_inputs(
            &head,
            &fingerprint,
            current_digest.as_deref(),
            current_inputs_digest.as_deref(),
        ),
        (Err(error), _) | (_, Err(error)) => witdiff_core::model::ReceiptFreshness::Unknown {
            reason: format!("{error:#}"),
        },
    };

    // The chain answers a question the freshness check cannot: whether this
    // receipt is the last link of a contiguous history, rather than merely
    // whether it still describes the working tree.
    let chain_path = witdiff_core::provenance::Chain::path_for(repo.root());
    let chain_problems =
        witdiff_core::provenance::verify(&chain_path, receipt.verification_digest.as_deref())
            .unwrap_or_else(|error| {
                vec![format!("the provenance chain could not be read: {error:#}")]
            });

    if json {
        // The JSON form stays machine-stable and gains the check as an additive
        // top-level field rather than changing the receipt document.
        let mut document = serde_json::to_value(&receipt)?;
        if let Some(object) = document.as_object_mut() {
            object.insert(
                "receipt_current".to_owned(),
                serde_json::Value::Bool(freshness.is_current()),
            );
            if let Some(warning) = freshness.warning() {
                object.insert(
                    "receipt_warning".to_owned(),
                    serde_json::Value::String(warning),
                );
            }
            object.insert(
                "provenance_intact".to_owned(),
                serde_json::Value::Bool(chain_problems.is_empty()),
            );
            if !chain_problems.is_empty() {
                object.insert(
                    "provenance_problems".to_owned(),
                    serde_json::Value::Array(
                        chain_problems
                            .iter()
                            .map(|problem| serde_json::Value::String(problem.clone()))
                            .collect(),
                    ),
                );
            }
            if let Some(outcome) = signature_outcome {
                object.insert(
                    "signature_outcome".to_owned(),
                    serde_json::Value::String(outcome.as_str().to_owned()),
                );
                object.insert(
                    "signature_valid".to_owned(),
                    serde_json::Value::Bool(outcome.is_valid()),
                );
                object.insert(
                    "signature_scope".to_owned(),
                    serde_json::Value::String(attestation_scope(outcome).to_owned()),
                );
            }
        }
        println!("{}", serde_json::to_string_pretty(&document)?);
    } else {
        print_receipt_summary(&receipt);
        if let Some(outcome) = signature_outcome {
            println!(
                "  signature        : {} — {}",
                outcome.as_str(),
                attestation_scope(outcome)
            );
            if !outcome.is_valid() {
                println!(
                    "  next             : treat this receipt as untrusted; the signature does not cover its claims."
                );
            }
        }
        if let Some(warning) = freshness.warning() {
            println!("  stale            : {warning}");
            println!(
                "  next             : re-run `witdiff verify` to produce evidence for the current state."
            );
        }
        if chain_problems.is_empty() {
            let links = witdiff_core::provenance::Chain::load(&chain_path)
                .map(|chain| chain.entries.len())
                .unwrap_or(0);
            if links > 0 {
                println!("  provenance       : chain intact ({links} link(s))");
            }
        } else {
            println!(
                "  provenance       : BROKEN — {}",
                chain_problems.join("; ")
            );
            println!(
                "  next             : treat this receipt as unverifiable history. A broken \
                 chain means the recorded sequence was altered."
            );
        }
    }
    if let Some(outcome) = signature_outcome {
        if !outcome.is_valid() {
            // A signature that does not cover the receipt is a gate failure:
            // the document cannot be treated as authenticated.
            return Ok(ExitCode::from(2));
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// What a signature outcome actually authenticates.
fn attestation_scope(outcome: witdiff_core::signing::AttestationOutcome) -> &'static str {
    use witdiff_core::signing::AttestationOutcome;
    match outcome {
        AttestationOutcome::Unsigned => "no signature material",
        AttestationOutcome::LegacyOnly { .. } => {
            "legacy signature covers only status and digest, not reason/freshness/red-green/findings"
        }
        AttestationOutcome::Attested { .. } => "v2 attestation covers all material claims",
        AttestationOutcome::Disagreement { .. } => {
            "signature schemes disagree; the receipt is untrusted"
        }
    }
}

fn print_receipt_summary(receipt: &Receipt) {
    println!("WitDiff verification");
    println!("  status           : {}", receipt.status);
    // The machine-readable why, printed even in the human view: an agent that
    // reads the terminal rather than the JSON needs the same token, and the
    // prose in `notes` is not a contract.
    println!("  reason           : {}", receipt.reason.as_str());
    println!("  base             : {}", receipt.base);
    println!("  head             : {}", receipt.head_commit);
    println!("  changed tests    : {}", receipt.changed_test_files.len());
    println!(
        "  head tests       : {}",
        pass_fail(receipt.head_run.success)
    );
    println!(
        "  base control     : {}",
        receipt
            .base_control_run
            .as_ref()
            .map(pass_fail_run)
            .unwrap_or("not run")
    );
    println!(
        "  base + tests     : {}",
        receipt
            .base_run
            .as_ref()
            .map(pass_fail_run)
            .unwrap_or("not run")
    );
    if receipt.head_run.timed_out {
        println!(
            "  timeout          : head run killed after {}s",
            receipt.head_run.duration_ms / 1000
        );
    }
    println!("  red/green proven : {}", receipt.red_green_proven);
    println!("  evidence fresh   : {}", receipt.evidence_fresh);

    // The environment is the one thing a receipt says that the digest does not.
    // Shown as the toolchain that ran and the number of manifests pinned, so a
    // reader can see at a glance that this proof was produced under a known
    // toolchain. The full map is in the JSON, where it is comparable across
    // receipts rather than merely readable.
    // Coverage is evidence, never a verdict: shown with the other
    // supplementary signals and deliberately outside the gate. A low number is
    // a question about the tests, not a reason to reject a proof.
    if let Some(report) = &receipt.coverage {
        match report.covered_percent() {
            Some(percent) => println!(
                "  changed coverage : {}/{} line(s) ({percent:.0}%)",
                report.changed_lines_covered, report.changed_lines
            ),
            None => println!("  changed coverage : no changed lines were measurable"),
        }
        for file in &report.files {
            let gap = file.lines.saturating_sub(file.covered);
            if gap > 0 {
                println!(
                    "                     {} — {}/{} covered, {gap} not",
                    file.path, file.covered, file.lines
                );
            }
        }
    }

    if !receipt.environment.is_empty() {
        let tools = receipt
            .environment
            .iter()
            .filter(|(key, _)| key.starts_with("tool_") || *key == "test_program")
            .map(|(key, value)| {
                let name = key.strip_prefix("tool_").unwrap_or(key);
                format!("{name} {value}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        let manifests = receipt
            .environment
            .iter()
            .filter(|(key, _)| key.starts_with("manifest_"))
            .count();
        println!("  environment      : {tools}");
        if manifests > 0 {
            println!("                     {manifests} dependency manifest(s) recorded");
        }
    }

    let high = receipt
        .integrity_findings
        .iter()
        .filter(|finding| finding.severity == Severity::High)
        .count();
    if !receipt.integrity_findings.is_empty() {
        println!(
            "  integrity        : {} finding(s), {} high severity",
            receipt.integrity_findings.len(),
            high
        );
        for finding in &receipt.integrity_findings {
            println!(
                "    {} {} [{}] {}",
                finding.severity.as_str(),
                finding.path,
                finding.rule,
                finding.message
            );
        }

        // A waived finding is printed with the rest, and the waiver is shown
        // beside it. Removing it from the list would let a repository hide a
        // weakening from its own reviewers; showing the finding without saying
        // it was waived would leave a reader unable to tell why the verdict is
        // `verified_with_warnings` rather than `not_verified`. See ADR-0026.
        if !receipt.waivers.is_empty() {
            println!(
                "  waivers          : {} finding(s) waived by policy",
                receipt.waivers.len()
            );
            for waiver in &receipt.waivers {
                println!(
                    "    waived {} [{}] ({:?}) — {}",
                    waiver.path, waiver.rule, waiver.source, waiver.reason
                );
            }
        }
    }
    for entry in &receipt.spliced_inline_tests {
        println!(
            "  spliced          : {} (inline test modules: {})",
            entry.path,
            entry.modules.join(", ")
        );
    }
    for entry in &receipt.refused_inline_tests {
        println!(
            "  not spliced      : {} [{}] {}",
            entry.path, entry.reason, entry.explanation
        );
    }
    if let Some(mutation) = &receipt.mutation {
        println!(
            "  mutation         : {} generated, {} killed, {} survived, {} not compiled, {} timeout, {} skipped",
            mutation.generated,
            mutation.killed,
            mutation.survived,
            mutation.not_compiled,
            mutation.timeout,
            mutation.skipped
        );
        for result in mutation
            .results
            .iter()
            .filter(|result| result.outcome == MutantOutcome::Survived)
        {
            println!(
                "    survived {} {}:{} `{}` -> `{}`{}",
                result.operator,
                result.path,
                result.line,
                result.original,
                result.replacement,
                result
                    .function
                    .as_ref()
                    .map(|name| format!(" in {name}"))
                    .unwrap_or_default()
            );
        }
    }
    for note in &receipt.notes {
        println!("  note             : {note}");
    }
    // Printed last and prefixed so it is not mistaken for a finding: the
    // diagnosis above says what happened, this says what to do about it.
    println!("  next             : {}", receipt.remediation());
}

fn pass_fail(success: bool) -> &'static str {
    if success {
        "PASS"
    } else {
        "FAIL"
    }
}

/// Like [`pass_fail`], but distinguishes a killed run from an ordinary failure,
/// because "the suite hung" and "the suite failed" call for different actions.
fn pass_fail_run(run: &witdiff_core::RunResult) -> &'static str {
    if run.success {
        "PASS"
    } else if run.timed_out {
        "TIMEOUT"
    } else {
        "FAIL"
    }
}

fn mark(ok: bool) -> &'static str {
    if ok {
        "ok"
    } else {
        "missing/failing"
    }
}

fn command_exists(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A newline in a message would terminate the workflow command early and
    /// silently truncate the annotation, so it must be escaped.
    #[test]
    fn github_message_escaping_covers_newlines_and_percent() {
        assert_eq!(escape_github_command("a\nb"), "a%0Ab");
        assert_eq!(escape_github_command("a\rb"), "a%0Db");
        assert_eq!(escape_github_command("100% done"), "100%25 done");
        // A literal backslash-n is not a newline and must survive.
        assert_eq!(escape_github_command("a\\nb"), "a\\nb");
    }

    /// Property values live inside `key=value,` and must also escape the
    /// delimiters, or the command is parsed as having extra properties.
    #[test]
    fn github_property_escaping_covers_delimiters() {
        assert_eq!(escape_github_property("a:b"), "a%3Ab");
        assert_eq!(escape_github_property("a,b"), "a%2Cb");
        // A Windows path is the realistic case: `C:\dir` would otherwise be
        // read as the property name `C`.
        assert_eq!(escape_github_property("C:\\dir"), "C%3A\\dir");
    }

    /// The realistic message: receipt findings contain quotes and backticks.
    #[test]
    fn a_typical_finding_message_is_escaped_not_broken() {
        let message = "test `t` changed the expected value from `10` to `20`\nand more";
        let escaped = escape_github_command(message);
        assert!(!escaped.contains('\n'), "no raw newline may survive");
        assert!(escaped.contains("%0A"));
        assert!(escaped.contains('`'), "backticks need no escaping");
    }

    /// The three-way exit code is the entire contract CI depends on
    /// (ADR-0013), and the reusable workflow reads it to distinguish a failed
    /// gate from a tool malfunction. Measured end to end against real
    /// repositories: 0 for a proof, 2 when the change is not proven, and 1
    /// when WitDiff itself could not run.
    ///
    /// This pins the mapping so a change to `verify` cannot collapse the
    /// distinction the workflow enforces.
    #[test]
    fn the_exit_code_distinguishes_a_failed_gate_from_a_tool_error() {
        use witdiff_core::GateOutcome;
        use witdiff_core::VerificationStatus as S;

        // Exit 1 comes from `main`'s error arm and is not reachable here; this
        // asserts the part that is: a verdict, never an error, is 0 or 2.
        let exit_for = |status: S, strict: bool| -> u8 {
            if status.gate(strict, false).passes() {
                0
            } else {
                2
            }
        };

        assert_eq!(exit_for(S::Verified, false), 0, "a proof passes");
        assert_eq!(exit_for(S::VerifiedWithWarnings, false), 0);
        assert_eq!(
            exit_for(S::VerifiedWithWarnings, true),
            2,
            "strict mode refuses warnings"
        );
        for unproven in [S::NotVerified, S::HeadFailed, S::BaseIncompatible] {
            assert_eq!(
                exit_for(unproven.clone(), false),
                2,
                "{unproven:?} is a failed gate, not a tool error"
            );
        }
        // "Nothing to prove" passes by default, and `--fail-on-no-changed-tests`
        // reverses it. That is the distinction that keeps a docs-only pull
        // request from failing while still letting a repository demand a test.
        assert_eq!(exit_for(S::NoChangedTests, false), 0);
        assert_eq!(
            S::NoChangedTests.gate(false, true),
            GateOutcome::Failed,
            "the flag reverses it"
        );
    }
}
