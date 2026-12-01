#!/usr/bin/env bash
# Verify that the release key in the GitHub secret matches the committed
# public key.
#
# Deliberately does NOT suppress stderr: an export that produces nothing is the
# failure this exists to detect, and hiding its cause is how it went unnoticed
# the first time.
set -uo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
PUBLIC_KEY="$HERE/release.asc"

COMMITTED="$(gpg --batch --with-colons --import-options show-only \
  --import < "$PUBLIC_KEY" 2>/dev/null | awk -F: '/^fpr:/{print $10; exit}')"

if [ -z "$COMMITTED" ]; then
  echo "FAIL: could not read a fingerprint from $PUBLIC_KEY" >&2
  exit 1
fi
echo "committed public key : $COMMITTED"

# Export the secret to a temporary file. The passphrase is prompted for by gpg's
# own pinentry, so it never passes through this script or the shell history.
tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT

echo "Exporting the private key — gpg will prompt for the passphrase."
if ! gpg --batch --armor --export-secret-keys "$COMMITTED" > "$tmp"; then
  echo "FAIL: exporting the private key failed (see gpg's message above)." >&2
  exit 1
fi

if ! grep -q 'BEGIN PGP PRIVATE KEY BLOCK' "$tmp"; then
  echo "FAIL: no private key was exported; the passphrase may be wrong." >&2
  exit 1
fi

EXPORTED="$(gpg --batch --with-colons --import-options show-only \
  --import < "$tmp" 2>/dev/null | awk -F: '/^fpr:/{print $10; exit}')"
echo "exported private key : $EXPORTED"

if [ "$COMMITTED" = "$EXPORTED" ]; then
  echo "OK: the private key you can export matches the committed public key."
else
  echo "MISMATCH: the export produced a different key." >&2
  exit 1
fi
