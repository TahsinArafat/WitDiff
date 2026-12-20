#!/bin/sh
# Remove a WitDiff install, without needing the binary.
#
#   ./uninstall.sh                    # what would be removed
#   ./uninstall.sh --execute          # remove it
#   ./uninstall.sh --keep-integrations
#
# Why this exists: `witdiff uninstall` needs the binary, and the documented
# install path is `curl ... | sh`, which leaves no copy of the installer either.
# So a user whose binary is broken, or whose alpha predates the `uninstall`
# subcommand, has no documented way back to a clean state. This script is the
# fallback, and it depends on nothing but a POSIX shell.
#
set -eu

REPO="TahsinArafat/WitDiff"
BRANCH="main"

EXECUTE=0
KEEP_INTEGRATIONS=0
SYSTEM=0

usage() {
  cat <<'USAGE'
Remove a WitDiff install.

  ./uninstall.sh                    # report what would be removed
  ./uninstall.sh --execute          # remove it
  ./uninstall.sh --keep-integrations # skip home integrations
  ./uninstall.sh --system            # also check /usr/local/bin

With no --execute nothing is deleted, so the dry run is the default: a
destructive script that acts the moment you run it is one you cannot inspect
first. Both witdiff uninstall and install.sh --uninstall exist and remove more
than this does; reach for those when they work.
USAGE
}

for arg in "$@"; do
  case "$arg" in
    -h|--help) usage; exit 0 ;;
    --execute) EXECUTE=1 ;;
    --keep-integrations) KEEP_INTEGRATIONS=1 ;;
    --system) SYSTEM=1 ;;
    *) echo "error: unknown option ${arg}" >&2; usage >&2; exit 2 ;;
  esac
done

remove=0
removed=0

# Never follow a symlink out of the directories this script owns, and never
# remove anything the installer would not have written. The guard below is the
# same one install.sh uses: the path must be inside a location the tool writes.
remove_path() {
  path="$1"
  case "$path" in
    "$HOME/.local/bin/witdiff"|"$HOME/.local/bin/witdiff.exe") ;;
    /usr/local/bin/witdiff|/usr/local/bin/witdiff.exe) ;;
    *)
      echo "error: $path is outside the known install locations; remove it yourself" >&2
      remove=1
      return
      ;;
  esac
  if [ -e "$path" ] || [ -L "$path" ]; then
    if [ "$EXECUTE" -eq 1 ]; then
      rm -f "$path"
      echo "  removed            : $path"
    else
      echo "  would remove       : $path"
    fi
    removed=$((removed + 1))
  fi
}

# Match the ownership records from integrations/install.sh, not the names
# of directories. This fallback handles home integrations; use the agent
# installer from the relevant project for project-scope cleanup.
plain_home_parents() (
  parent=$(dirname -- "$1")
  while [ "${parent%/}/" != "$home_root" ]; do
    if [ -L "$parent" ] || { [ -e "$parent" ] && [ ! -d "$parent" ]; }; then
      return 1
    fi
    parent=$(dirname -- "$parent")
  done
)

remove_owned() {
  path="${home_root}$1"
  record="${home_root}.witdiff/integrations-v1/global/$2"
  if ! plain_home_parents "$path" || [ -L "$path" ]; then
    printf '  kept (linked path) : %s\n' "$path"
    return
  fi
  [ -e "$path" ] || return 0
  if ! plain_home_parents "$record" || [ -L "$record" ] || [ ! -f "$record" ]; then
    printf '  kept (unrecorded)  : %s\n' "$path"
    return
  fi
  if [ ! -f "$path" ] || ! cmp -s "$path" "$record"; then
    printf '  kept (modified)    : %s\n' "$path"
    return
  fi
  if [ "$EXECUTE" -eq 1 ]; then
    rm -f -- "$path" "$record"
    printf '  removed            : %s\n' "$path"
    case "$path" in
      */skills/witdiff/SKILL.md) rmdir -- "$(dirname -- "$path")" 2>/dev/null || true ;;
    esac
  else
    printf '  would remove       : %s\n' "$path"
  fi
  removed=$((removed + 1))
}

echo "WitDiff uninstall"
echo

echo "Binary"
for candidate in "$HOME/.local/bin/witdiff" "$HOME/.local/bin/witdiff.exe"; do
  remove_path "$candidate"
done
if [ "$SYSTEM" -eq 1 ]; then
  remove_path /usr/local/bin/witdiff
  remove_path /usr/local/bin/witdiff.exe
fi

if [ "$KEEP_INTEGRATIONS" -eq 0 ]; then
  echo
  echo "Agent integrations (home)"
  home_root=$(CDPATH= cd -P -- "$HOME" && pwd -P)
  home_root="${home_root%/}/"
  remove_owned ".claude/skills/witdiff/SKILL.md" "claude-skill"
  remove_owned ".config/opencode/plugins/witdiff.ts" "opencode-plugin"
  remove_owned ".config/opencode/skills/witdiff/SKILL.md" "opencode-skill"

  echo
  echo "Pi keeps its own record. Inspect it with:"
  echo "  grep -A2 packages .pi/settings.json    # or ~/.pi/agent/settings.json"
  echo "and remove the entry with \`pi remove <source>\`."
fi

echo
if [ "$remove" -eq 1 ]; then
  echo "Some paths are outside the known install locations; remove them yourself."
  exit 1
fi
if [ "$EXECUTE" -eq 0 ]; then
  echo "Dry run: nothing was removed. Re-run with --execute to remove it."
  exit 0
fi
echo "Done: ${removed} removed."
if [ "$removed" -eq 0 ]; then
  echo "No binary or unchanged recorded integrations were removed."
fi
