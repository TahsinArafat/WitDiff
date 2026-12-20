# WitDiff

**It will not call a change verified unless a test proves it.**

A coding agent can say "tests pass" when the new test would have passed before
the fix, when it quietly weakened an assertion, or when the run happened before
the final edit. WitDiff runs the experiment that distinguishes those cases, and
refuses to issue a verdict when it cannot.

It runs one experiment: **transplant the changed tests onto the base revision
and require them to fail there and pass here.** A test that passes on both
revisions proves nothing, however confident anyone is.

```text
     change          base revision
        |                  |
        v                  v
   HEAD suite  ->  transplant tests  ->  BASE suite
      PASS                                  FAIL
        \                 |                /
         `---- proof: red/green ----------'
                        |
                        v
              JSON receipt + exit code
```

No LLM is asked whether the work is correct. The evidence is exit codes, test
output, diffs and hashes.

**What WitDiff does not do.** It does not find bugs, does not improve code, and
does not make an agent better at either. A controlled comparison across two
models found no increase in defects found; what differed was that the WitDiff arm
produced tests and a checkable receipt where the control produced neither. See
[the case study](docs/case-study.md) — its headline is a null result, and that is
the honest one. What WitDiff offers is narrower and more useful than a quality
claim: it is a refusal to round up.

**Quick start** — [install](#install), then `witdiff init && witdiff verify
--base origin/main` ([use](#use)). **Trying it out?** [`./demo/run.sh`](#see-it-work)
shows it catching a test that proves nothing.

<details>
<summary>Contents</summary>

- [Install](#install) · [Use](#use) · [See it work](#see-it-work)
- [What it checks](#what-it-checks) · [Work with your agent](#work-with-your-agent)
- [Documentation](#documentation) · [Principles](#principles) · [License](#license)

</details>

## Install

```bash
curl -fsSL https://raw.githubusercontent.com/TahsinArafat/WitDiff/main/install.sh | sh
```

Linux, macOS and Windows (POSIX shell). Installs to `~/.local/bin` — make sure
that is on your `PATH`.

Then, in the repository you want to check:

```bash
cd your-repo
witdiff init                             # detect the toolchain, write witdiff.toml
witdiff verify --base origin/main        # run the proof
```

`--base` is the branch you are merging into. That is the whole workflow; nothing
else is required to get a verdict.

<details>
<summary><strong>Why it is safe to pipe into <code>sh</code></strong>, and the rest of the install detail</summary>

The installer selects the latest **stable** release for your platform, **verifies
it against the release's `SHA256SUMS`**, and installs to `~/.local/bin`. If the
checksum does not match, nothing is installed. It never uses `sudo`; an
unwritable destination is reported, not escalated.

The installer checks the checksum but not a signature, because it has no key to
trust. Stable releases also publish `SHA256SUMS.asc`, a detached GPG signature
over the checksums. To check one yourself, download the archive and both
checksum files from the release page, then:

```bash
curl -fsSL https://raw.githubusercontent.com/TahsinArafat/WitDiff/main/docs/keys/release.asc | gpg --import
gpg --verify SHA256SUMS.asc SHA256SUMS
grep 'witdiff-x86_64-unknown-linux-gnu.tar.gz' SHA256SUMS | sha256sum -c -
```

Signature first, checksum second — `sha256sum -c` warns and exits `0` on a line
it cannot parse, so a corrupted `SHA256SUMS` can pass while checking nothing.
See [`docs/keys/README.md`](docs/keys/README.md) for the full sequence, the
fingerprint to compare against, and why a checksum alone does not authenticate
who published the archive.

**Options:** Pin any published tag with `--version`, including a prerelease.

```bash
# Through the same one-liner — no repository needed.
curl -fsSL https://raw.githubusercontent.com/TahsinArafat/WitDiff/main/install.sh | sh -s -- --version v1.0.1
curl -fsSL https://raw.githubusercontent.com/TahsinArafat/WitDiff/main/install.sh | sh -s -- --to /usr/local/bin
curl -fsSL https://raw.githubusercontent.com/TahsinArafat/WitDiff/main/install.sh | sh -s -- --force
```

Cloning the repository instead makes the flags shorter: `./install.sh --help`
after `git clone https://github.com/TahsinArafat/WitDiff`. Both forms are the
same script and behave identically; the URL form is the one that works if you
only have the binary.

**Updating.** `witdiff doctor` prints the installed version and tells you when a
newer release exists on your channel. It also reports which test framework
WitDiff will use, and whether that was read from a `witdiff.toml` (`ok`) or
inferred from the repository (`inferred`) — an inferred classifier is a starting
point to confirm, not a verified one. It does not install anything, and it never
runs during `verify` — verification stays offline and a receipt always describes
the tool that produced it. For prereleases, use the exact tagged update command
printed by `doctor`. To update a stable installation:

```bash
curl -fsSL https://raw.githubusercontent.com/TahsinArafat/WitDiff/main/install.sh | sh -s -- --force
```

Silence it with `WITDIFF_NO_UPDATE_CHECK=1`, or by setting `check = false` under
`[updates]` in `witdiff.toml`. See [ADR-0024](docs/adr/0024-update-notification.md).

**Windows (PowerShell)** — the installer is a POSIX shell script. Download the
zip and verify it directly:

```powershell
$V = "1.0.1"
$u = "https://github.com/TahsinArafat/WitDiff/releases/download/v$V"
Invoke-WebRequest "$u/witdiff-x86_64-pc-windows-msvc.zip" -OutFile witdiff.zip
Invoke-WebRequest "$u/SHA256SUMS" -OutFile SHA256SUMS
$expected = (Select-String -Path SHA256SUMS -Pattern "witdiff-x86_64-pc-windows-msvc.zip").Line.Split()[0]
$actual = (Get-FileHash witdiff.zip -Algorithm SHA256).Hash.ToLower()
if ($expected -ne $actual) { throw "checksum mismatch; not installing" }
Expand-Archive witdiff.zip -DestinationPath .

# Install it somewhere on your PATH, and make that permanent.
$dest = "$env:LOCALAPPDATA\Programs\witdiff"
New-Item -ItemType Directory -Force -Path $dest | Out-Null
Move-Item -Force witdiff.exe "$dest\witdiff.exe"
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if ($userPath -notlike "*$dest*") {
    [Environment]::SetEnvironmentVariable("Path", "$userPath;$dest", "User")
}
Write-Host "Installed to $dest. Restart your terminal, then run: witdiff doctor"
```

**From source**, needing Rust 1.88 or newer:

```bash
cargo install --locked --git https://github.com/TahsinArafat/WitDiff --tag v1.0.1 witdiff
```

**Every published platform:**

| Platform | Archive |
| --- | --- |
| Linux x64 | `witdiff-x86_64-unknown-linux-gnu.tar.gz` |
| Linux arm64 | `witdiff-aarch64-unknown-linux-gnu.tar.gz` |
| macOS Apple Silicon | `witdiff-aarch64-apple-darwin.tar.gz` |
| Windows x64 | `witdiff-x86_64-pc-windows-msvc.zip` |

On **Apple Silicon**, use the arm64 archive; it runs natively. On an **Intel
Mac**, no prebuilt archive is published; build from source with the Cargo
command above. [Rosetta](https://support.apple.com/en-us/102527) translates
Intel apps for Apple Silicon, not arm64 apps for Intel Macs.

</details>

### Wire it into your agent

```bash
curl -fsSL https://raw.githubusercontent.com/TahsinArafat/WitDiff/main/integrations/install.sh | sh
```

Installs the package for whichever harnesses it finds on your `PATH` — **Claude
Code**, **OpenCode**, **Cursor**, **Pi** — into the current project. If it finds
none it installs all of them, because "not on my `PATH`" is not the same as "not
used"; `WITDIFF_INSTALL_ALL=1` forces every one.

```bash
U=https://raw.githubusercontent.com/TahsinArafat/WitDiff/main/integrations/install.sh
curl -fsSL $U | sh -s -- --global     # user config instead of this project
curl -fsSL $U | sh -s -- --uninstall  # remove only what it installed
```

The installer leaves existing files in place and records only the files it
creates. See [`integrations/`](integrations) for what each harness gets.

### Uninstall

```bash
witdiff uninstall --dry-run          # see what would be removed
witdiff uninstall                    # this binary, plus recorded agent files
witdiff uninstall --keep-integrations
```

Run it from the directory where you installed the project integrations, or
point to that directory with `--repo`. It also checks integrations installed
with `--global`. To leave the binary alone and remove only the agent files:

```bash
U=https://raw.githubusercontent.com/TahsinArafat/WitDiff/main/integrations/install.sh
curl -fsSL $U | sh -s -- --uninstall            # this project
curl -fsSL $U | sh -s -- --uninstall --global   # your home configuration
```

Only recorded, unchanged integration files are removed. Edited files, extra
files in those folders, and older or manual installs without a record stay
in place. [See which files to review for a legacy uninstall](integrations/README.md#uninstall).

<details>
<summary>If neither works — the binary is broken, or you are on an older version</summary>

Two standalone scripts need nothing but a shell:

```bash
curl -fsSL https://raw.githubusercontent.com/TahsinArafat/WitDiff/main/uninstall.sh | sh
```

That is a dry run: it prints what it would remove and deletes nothing. Add
`--execute` to actually remove it, or `--keep-integrations` to leave the agent
packages alone. On Windows:

```powershell
irm https://raw.githubusercontent.com/TahsinArafat/WitDiff/main/uninstall.ps1 | iex
# or download it, then: .\uninstall.ps1 -Execute
```

These fallback scripts check standard per-user binary locations and recorded
home integrations. For a system-wide binary, add `--system` (PowerShell:
`-System`). To remove project integrations, use the integration installer from
that project. Shared agent folders are left in place.

</details>

## Use

In the repository you want to check:

```bash
witdiff init                             # detect the toolchain, write witdiff.toml
witdiff verify --base origin/main        # run the proof
```

`--base` should be the branch you are merging into.

Two more commands answer questions the receipt alone does not:

```bash
witdiff inspect --base origin/main       # which files count as tests, and why
witdiff receipt                          # re-read the last verdict without re-running
witdiff doctor                           # is the toolchain usable, and was it configured?
```

`inspect` is the one to reach for when a change reports `no_changed_tests` and
you expected a proof: it shows how each path was classified.

```text
WitDiff verification
  status           : verified
  base             : origin/main
  head             : 55cc9b...
  changed tests    : 1
  head tests       : PASS
  base control     : PASS
  base + tests     : FAIL
  red/green proven : true
  evidence fresh   : true
```

For CI and agents, add `--strict --json`:

```bash
witdiff verify --base origin/main --strict --json
```

The exit code is three signals, not two:

| Code | Meaning |
| --- | --- |
| `0` | Proven, or there was nothing to prove |
| `1` | WitDiff itself failed to run — a tool error, not a result |
| `2` | Verification did not pass |

Exit 0 is not by itself proof. `status` in the receipt says what was
established; [`docs/verification-model.md`](docs/verification-model.md) explains
every value.

## See it work

```bash
./demo/run.sh
```

Builds a real repository where a fix is accompanied by a test that passes on
both revisions, so plain `cargo test` is green and the test proves nothing.
WitDiff reports `not_verified`. The same fix with a test that constrains the
behaviour reports `verified`.

See [`demo/`](demo) for the agent-driven version, including a real Pi session.

## What it checks

**Red/green proof** — the core claim, for Rust, Python (pytest), Go,
Java (JUnit), Ruby (Minitest, RSpec), JavaScript/TypeScript (Jest, Vitest) and
PHP (PHPUnit, Pest).

**Test-integrity findings** — a change that weakens its own tests is reported:
removed or trivialized assertions, changed expectations, newly skipped tests,
removed error checks, removed `match` arms, and a new test that asserts a test
double's own configured answer. Structural, through each language's own parser or
tokenizer, for all seven languages.

**Supplementary evidence**, neither of which changes the verdict:

- **Mutation** (Rust and Python) — does the suite notice a change to the code it
  covers?
- **Coverage** (Rust) — of the lines this change added, how many did the tests
  run?

**Receipts** — a content digest binding the receipt to the code it describes,
optional Ed25519 signatures, the toolchain and dependency manifests used, and an
append-only provenance chain across runs.

## Work with your agent

WitDiff is a CLI plus JSON, so any harness can use it. Ready-made integrations:

| Harness | What you get | Install |
| --- | --- | --- |
| [Claude Code](integrations/claude) | `witdiff` skill | copy to `.claude/skills/` |
| [OpenCode](integrations/opencode) | plugin + `witdiff_verify` tool (v2) | copy to `.opencode/plugins/` |
| [Pi](integrations/pi) | package with skill | `pi install ./integrations/pi` |
| [Cursor](integrations/cursor) | always-on rule | copy to `.cursor/rules/` |
| Anything else | project instructions | [AGENTS.md snippet](integrations/generic/AGENTS.md) |

Each one carries the same rule: run the tool, quote the receipt, and never
present a failed gate as success.

Also available: a [GitHub Actions workflow](.github/workflows/witdiff.yml) that
annotates pull requests, with [an opt-in base-owned policy](docs/quickstart.md#use-a-base-owned-policy-in-ci),
and an [MCP server](crates/witdiff-mcp) exposing `inspect`, `verify` and
`receipt` over stdio.

## Documentation

| | |
| --- | --- |
| [Case study](docs/case-study.md) | What WitDiff contributes, measured against an agent without it |
| [Support matrix](docs/support-matrix.md) | What is verified per language, and what is not |
| [Verification model](docs/verification-model.md) | What each status means, and why |
| [Receipt format](docs/receipt.md) | Every field a consumer can rely on |
| [Benchmark](docs/benchmark.md) | The adversarial corpus, and what it does *not* measure |
| [Quickstart](docs/quickstart.md) | A first run, step by step |
| [Roadmap](docs/roadmap.md) | What is done, and what is next |
| [Architecture decisions](docs/decisions.md) | The ADRs behind the design |
| [Release signing](docs/keys/README.md) | Verifying a download, and the key fingerprint |
| [Working on WitDiff](AGENTS.md) | The engineering contract for contributors |

## Principles

1. **Deterministic evidence before model judgment.**
2. **An LLM may interpret a receipt, but it never creates a `verified` state.**
3. **Verification belongs to an exact workspace fingerprint.**
4. **Core verification must work offline.**
5. **Vendor integrations are thin wrappers around the same core CLI and API.**
6. **Unknown evidence is reported as unknown; never silently upgraded to proof.**

### What `verified` does not mean

`verified` means one specific thing: **the changed tests demonstrate a
behavioral difference between the base revision and this one.** The test passes
here and fails on the base for a recognized test-failure reason.

It does not mean the change is correct, complete, or what you asked for.

- A test that **asserts something irrelevant is still verified**. WitDiff proves
  the test distinguishes the two revisions; if it distinguishes them by checking
  the wrong thing, the proof is real and the change is still wrong.
- **Behavior no test exercises is not covered.** A page rendering, a request
  returning the right body — confirmed by hand — is evidence WitDiff cannot see
  and does not claim.
- It is **a guard against false confidence, not a source of confidence**. The
  question it answers is "could this test have passed without the change?", and
  `not_verified` is often the more useful answer, because it is the case a green
  suite hides.

Where the evidence is thinner than the word suggests, the receipt says so rather
than rounding up. See [`docs/verification-model.md`](docs/verification-model.md).

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
