#!/bin/sh
# Install the WitDiff agent integrations into a project (or your home config).
#
#   ./install.sh                     # into the current directory
#   ./install.sh /path/to/project    # into a specific project
#   ./install.sh --global            # into ~/.claude, ~/.config/opencode
#   ./install.sh --uninstall         # remove what this script installed
#
# Existing files are never overwritten: a skill you have edited is not something
# an installer should silently replace. Each skipped file is reported.

set -eu

# Usage before anything else. The download of package tarballs below runs for
# every invocation when this script is piped (including `--help`), and `--help`
# through `curl | sh` was broken twice over: it fetched packages it does not
# need, and then failed to print the header it asked for. A reader who found
# this one-liner in a README wants the flags, not a network round trip.
usage() {
  cat <<'USAGE'
Install the WitDiff agent integrations into a project (or your home config).

  install.sh                     # into the current directory
  install.sh /path/to/project    # into a specific project
  install.sh --global            # into ~/.claude, ~/.config/opencode
  install.sh --uninstall         # remove unchanged files this script installed
  install.sh --uninstall --dry-run # list what would be removed

Existing files are never overwritten: a skill you have edited is not something
an installer should silently replace. Each skipped file is reported.
USAGE
}
for arg in "$@"; do
  case "$arg" in
    -h|--help) usage; exit 0 ;;
  esac
done

REPO="TahsinArafat/WitDiff"
BRANCH="main"

GLOBAL=0
TARGET=""
UNINSTALL=0
DRY_RUN=0

for arg in "$@"; do
  case "$arg" in
    --global) GLOBAL=1 ;;
    --uninstall) UNINSTALL=1 ;;
    --dry-run) DRY_RUN=1 ;;
    --*) echo "error: unknown option $arg" >&2; exit 2 ;;
    *) TARGET="$arg" ;;
  esac
done
if [ "$DRY_RUN" -eq 1 ] && [ "$UNINSTALL" -eq 0 ]; then
  echo "error: --dry-run is only available with --uninstall" >&2
  exit 2
fi

if [ "$GLOBAL" -eq 1 ]; then
  scope_root="$HOME"
  scope_kind="global"
  opencode=".config/opencode"
else
  scope_root="${TARGET:-.}"
  scope_kind="project"
  opencode=".opencode"
fi
if ! ROOT=$(CDPATH= cd -P -- "$scope_root" && pwd -P); then
  echo "error: $scope_root is not a directory" >&2
  exit 1
fi
ROOT="${ROOT%/}/"
STATE="${ROOT}.witdiff/integrations-v1/$scope_kind"

# A receipt is a byte-for-byte copy of a file the installer actually placed.
# Names are fixed by this script, not by arbitrary paths in a receipt.
# Skip linked path components below the explicitly selected scope.
plain_parents() (
  parent=$(dirname -- "$1")
  while [ "$parent" != "${ROOT%/}" ] && [ "${parent%/}/" != "$ROOT" ]; do
    if [ -L "$parent" ] || { [ -e "$parent" ] && [ ! -d "$parent" ]; }; then
      return 1
    fi
    parent=$(dirname -- "$parent")
  done
)

if [ "$UNINSTALL" -eq 1 ]; then
  removed=0
  remove_owned() {
    path="${ROOT}$1"
    record="$STATE/$2"
    if ! plain_parents "$path" || [ -L "$path" ]; then
      printf '  kept (linked path) : %s\n' "$path"
      return
    fi
    [ -e "$path" ] || return 0
    if ! plain_parents "$record" || [ -L "$record" ] || [ ! -f "$record" ]; then
      printf '  kept (unrecorded)  : %s\n' "$path"
      return
    fi
    if [ ! -f "$path" ] || ! cmp -s "$path" "$record"; then
      printf '  kept (modified)    : %s\n' "$path"
      return
    fi
    if [ "$DRY_RUN" -eq 1 ]; then
      printf '  would remove       : %s\n' "$path"
    else
      rm -f -- "$path" "$record"
      printf '  removed            : %s\n' "$path"
      # The skill folder is private to this package; keep all other directories.
      case "$path" in
        */skills/witdiff/SKILL.md) rmdir -- "$(dirname -- "$path")" 2>/dev/null || true ;;
      esac
    fi
    removed=$((removed + 1))
  }

  echo "Removing WitDiff agent integrations from $ROOT"
  remove_owned ".claude/skills/witdiff/SKILL.md" "claude-skill"
  remove_owned "$opencode/plugins/witdiff.ts" "opencode-plugin"
  remove_owned "$opencode/skills/witdiff/SKILL.md" "opencode-skill"
  if [ "$GLOBAL" -eq 0 ]; then
    remove_owned ".cursor/rules/witdiff.mdc" "cursor-rule"
  fi

  if [ "$DRY_RUN" -eq 1 ]; then
    echo "Dry run: $removed integration file(s) would be removed. Nothing was changed."
  else
    echo "Done: $removed integration file(s) removed."
  fi
  if command -v pi >/dev/null 2>&1; then
    echo "Pi tracks its own packages; run pi list and pi remove <source> if needed."
  fi
  exit 0
fi

# When this script is piped into a shell, `$0` is the interpreter (`sh`), not a
# path, so its directory is `/bin` — and the packages it installs are siblings
# of the script in the repository. `curl ... | sh` therefore found no packages
# and reported "0 installed" while exiting 0, which reads as success.
#
# The check is whether this script's own directory actually contains the files
# it is about to copy, not whether `$0` looks like a path: a symlink, a wrapper,
# or a different working directory would defeat a test on `$0`.
SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" 2>/dev/null && pwd || echo "")
FETCHED=""
SRC="$SCRIPT_DIR"

if [ ! -d "$SCRIPT_DIR/opencode" ] || [ ! -d "$SCRIPT_DIR/pi" ]; then
  echo "The packages are not beside this script (it was piped into a shell)."
  echo "Downloading them from ${REPO}@${BRANCH}..."
  echo
  FETCHED=$(mktemp -d)
  trap 'rm -rf "$FETCHED"' EXIT INT TERM
  curl -fsSL --proto '=https' --tlsv1.2 \
    "https://codeload.github.com/${REPO}/tar.gz/refs/heads/${BRANCH}" \
    -o "$FETCHED/repo.tar.gz" || {
      echo "error: could not download the packages; install from a checkout instead:" >&2
      echo "  git clone https://github.com/${REPO} && cd WitDiff" >&2
      exit 1
    }
  tar xzf "$FETCHED/repo.tar.gz" -C "$FETCHED" || {
    echo "error: could not unpack the download" >&2
    exit 1
  }
  SRC=$(find "$FETCHED" -maxdepth 1 -type d -name 'WitDiff-*' | head -1)/integrations
  [ -d "$SRC/pi" ] || {
    echo "error: the download did not contain integrations/pi" >&2
    exit 1
  }
fi
installed=0
skipped=0

# An original is saved only after an exclusive creation, never on a skipped
# install. Re-running the installer cannot adopt an existing or edited file.
place() {
  src=$1
  dest="${ROOT}$2"
  record="$STATE/$3"
  if ! plain_parents "$dest" || [ -L "$dest" ]; then
    printf '  linked, left alone : %s\n' "$dest"
    skipped=$((skipped + 1))
    return
  fi
  if [ -e "$dest" ]; then
    printf '  exists, left alone : %s\n' "$dest"
    skipped=$((skipped + 1))
    return
  fi
  if ! plain_parents "$record" || [ -L "$record" ] || { [ -e "$record" ] && [ ! -f "$record" ]; }; then
    printf 'error: cannot safely record this installation at %s\n' "$record" >&2
    exit 1
  fi
  if [ ! -d "$STATE" ]; then
    (umask 077; mkdir -p -- "$STATE"; set -C; printf '*\n' > "$STATE/.gitignore")
  fi
  mkdir -p -- "$(dirname -- "$dest")"
  stage=$(mktemp "$STATE/.original.XXXXXX")
  if ! cp "$src" "$stage" || ! (set -C; cat "$stage" > "$dest"); then
    rm -f -- "$stage"
    printf 'error: could not create %s without overwriting it\n' "$dest" >&2
    exit 1
  fi
  if ! mv -f -- "$stage" "$record"; then
    printf 'error: %s was written but its install record could not be saved\n' "$dest" >&2
    exit 1
  fi
  printf '  installed          : %s\n' "$dest"
  installed=$((installed + 1))
}

# Which harnesses are present. A harness that is absent gets nothing: writing
# rules for an editor nobody has is clutter in a directory the user will
# eventually have to clean up by hand.
#
# The override exists because "not on PATH" is not the same as "not used" —
# a GUI-application wrapper, an alias, or a harness launched from elsewhere all
# fail a PATH check. `WITDIFF_INSTALL_ALL=1` installs everything.
have() {
  [ "${WITDIFF_INSTALL_ALL:-0}" = "1" ] && return 0
  command -v "$1" >/dev/null 2>&1
}

selected=""
for candidate in claude opencode cursor pi; do
  if have "$candidate"; then selected="$selected $candidate"; fi
done

# Nothing found is not evidence of absence, so every harness is selected rather
# than none: a user who ran this clearly wants the integration, and a checker
# that installs nothing is worse than one that installs too much.
#
# `WITDIFF_ALL` is what the install guards consult. An earlier version set a
# display string here while the guards still called `have`, so it announced
# "all integrations will be installed" and then installed none — the two
# disagreed, and the message made it look deliberate.
if [ -z "$selected" ]; then
  WITDIFF_ALL=1
  echo "No agent CLI found on PATH, so all integrations will be installed."
  echo "To install only one, put that harness on your PATH."
  echo
fi

# Whether a harness is included, from the single decision made above.
wanted() {
  [ "${WITDIFF_ALL:-0}" = "1" ] && return 0
  case " $selected " in *" $1 "*) return 0 ;; esac
  return 1
}

echo "Harnesses:${selected:- all}"
echo

echo "Installing WitDiff agent integrations into $ROOT"
echo

if wanted claude; then
  echo "Claude Code (.claude/skills/)"
  place "$SRC/claude/skills/witdiff/SKILL.md" ".claude/skills/witdiff/SKILL.md" "claude-skill"
  echo
fi

if wanted opencode; then
  echo "OpenCode (.opencode/)"
  place "$SRC/opencode/plugins/witdiff.ts" "$opencode/plugins/witdiff.ts" "opencode-plugin"
  place "$SRC/opencode/skills/witdiff/SKILL.md" "$opencode/skills/witdiff/SKILL.md" "opencode-skill"
  echo
fi

if wanted cursor; then
  echo "Cursor (.cursor/rules/)"
  if [ "$GLOBAL" -eq 1 ]; then
    echo "  cursor rules are per-project; skipped in --global mode"
  else
    place "$SRC/cursor/rules/witdiff.mdc" ".cursor/rules/witdiff.mdc" "cursor-rule"
  fi
  echo
fi

if wanted pi; then
  echo "Pi"
  # When the packages were downloaded, a local path is a temporary directory
  # this script deletes on exit. Pi records the source it is given, so a path
  # into that directory resolves to nothing the moment the trap fires —
  # observed: `pi install` succeeded and the recorded path was already gone.
  # A git source is stable and needs no local copy. Otherwise the checkout is
  # used by absolute path, because `pi install --local` records the source
  # relative to the settings file and a path escaping the project becomes a
  # chain of `../` that breaks when either directory moves.
  if [ -n "$FETCHED" ]; then
    PI_SOURCE="git:github.com/${REPO}@${BRANCH}"
  else
    PI_SOURCE="$SRC/pi"
  fi

  if [ "$GLOBAL" -eq 1 ]; then
    pi install "$PI_SOURCE" || echo "  pi install failed; see its message above"
  else
    (cd "$ROOT" && pi install "$PI_SOURCE" --local) || echo "  pi install failed; see its message above"
  fi
  echo "  note: pi records this source in settings; re-run after moving a local checkout"
  echo
fi

echo
echo "Done: ${installed} installed, ${skipped} left alone."
echo
echo "Verify that witdiff itself is usable before relying on it:"
echo "  witdiff doctor"
