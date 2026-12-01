# Release signing

Release archives are published with a `SHA256SUMS` file and, when a key is
configured, a detached GPG signature over it: `SHA256SUMS.asc`.

A checksum alone proves the archive did not change after the checksum was
written. It does not prove who wrote it — both travel through the same channel,
so a compromised release can replace them together. The signature binds
`SHA256SUMS` to a key the operator holds.

## Verifying a download

```bash
# 1. Import the project's public key once.
gpg --import docs/keys/release.asc

# 2. Download the archive and both checksum files from the release page.
curl -fsSLO <release-url>/witdiff-x86_64-unknown-linux-gnu.tar.gz
curl -fsSLO <release-url>/SHA256SUMS
curl -fsSLO <release-url>/SHA256SUMS.asc

# 3. Verify the signature over the checksums.
gpg --verify SHA256SUMS.asc SHA256SUMS

# 4. Verify the archive against the signed checksums.
grep 'witdiff-x86_64-unknown-linux-gnu.tar.gz' SHA256SUMS | sha256sum -c -
```

Step 3 is the one that matters. A successful step 4 without step 3 means only
that the archive matches a file nobody has authenticated.

The order is not cosmetic. `sha256sum -c` **warns and exits 0** on a line it
cannot parse, so a `SHA256SUMS` truncated or corrupted in transit can pass step 4
while checking nothing. Step 3 is what rules that out: the signature covers the
checksum file itself.

On a fresh keyring, step 3 also prints:

```text
gpg: WARNING: This key is not certified with a trusted signature!
```

That is expected and is not a failure — the signature is good; gpg is saying only
that you have not independently vouched for the key, and the exit code is 0.
Establishing that the fingerprint belongs to this project is your decision, and
it is the part of the chain gpg cannot make for you.

`install.sh` performs step 4 automatically. It does not perform step 3, because
it has no key to trust; verifying the signature is the operator's decision.

## Configuring the release key

The private key is supplied as repository secrets and is never created or stored
by the workflow, the same rule receipts follow (ADR-0022).

| Secret | Required | Purpose |
| --- | --- | --- |
| `RELEASE_GPG_PRIVATE_KEY` | for stable tags | Armored private key. Without it a stable tag is refused. |
| `RELEASE_GPG_PASSPHRASE` | if the key has one | Passed to `gpg` over a file descriptor, never on a command line. |

Generate a key, export it, and add both as secrets:

```bash
gpg --batch --generate-key <<'EOF'
Key-Type: eddsa
Key-Curve: ed25519
Key-Usage: sign
Name-Real: WitDiff Release
Name-Email: releases@users.noreply.github.com
Expire-Date: 2y
%no-protection
EOF

# Export the public half into this directory so CI can verify its own signature.
gpg --armor --export 'WitDiff Release' > docs/keys/release.asc

# Export the private half into RELEASE_GPG_PRIVATE_KEY.
gpg --armor --export-secret-keys 'WitDiff Release'
```

Commit `docs/keys/release.asc`. A workflow that signs but cannot verify its own
signature warns; a release whose signature nobody can check is not much better
than an unsigned one.

## Checking your own key pair

Before trusting a release, confirm the private key you hold is the one the
committed public key describes:

```bash
docs/keys/verify-release-key.sh
```

It prompts for the passphrase through gpg's own pinentry, prints both
fingerprints, and exits non-zero on a mismatch — including the case where the
export yields nothing because the passphrase is wrong. It suppresses no errors:
an export that produces no output is the failure this exists to catch, and
hiding its cause is how it went unnoticed once already.

## Behaviour without a key

- **Prerelease tag** (`-alpha`, `-beta`, `-rc`): published unsigned, with a
  warning on the run. An alpha is for testing the pipeline.
- **Stable tag**: the release job fails. An unsigned `v1.0.0` is the specific
  thing this exists to prevent.

The signing key must be able to sign, and the published public key must match it.
A mismatch fails the job at the verification step rather than publishing a
signature the project's own key cannot check.
## The key this project uses

```text
fingerprint: E9AA806C848DFA4BD0FB94070A9655D672291867
algorithm:   ed25519 (sign only)
created:     2026-12-01
expires:     2028-11-30
uid:         WitDiff Release <releases@users.noreply.github.com>
```

Compare this fingerprint against what `gpg --import docs/keys/release.asc`
reports before trusting a signature. A signature that verifies against a *different*
fingerprint is not a WitDiff release.

The key expires on 2028-11-30. Before then, extend it and re-export:

```bash
gpg --quick-set-expire E9AA806C848DFA4BD0FB94070A9655D672291867 2y
gpg --armor --export E9AA806C848DFA4BD0FB94070A9655D672291867 > docs/keys/release.asc
```

An expired key still verifies old releases, but `gpg` warns about it, so a
lapsed expiry turns a good release into a confusing one.
