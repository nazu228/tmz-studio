# Releasing and signing

Official releases are built by `.github/workflows/release.yml` from a version
tag. The workflow verifies the tree, builds the NSIS installer, signs the
updater artifact with the Tauri/minisign key, writes `latest.json`, and
publishes the GitHub release.

## Generate the signing key (owner only)

Run this on a trusted machine, outside the repository:

```powershell
npx --yes @tauri-apps/cli@2 signer generate -w "$env:USERPROFILE\.tauri\tmz-studio.key"
```

Choose a strong password when prompted. Never commit the private key or its
password. The generated `.key.pub` file is public.

Put the public key into `src-tauri/tauri.conf.json` as
`plugins.updater.pubkey`.

**The value is the content of the `.key.pub` file AS-IS — copy the file
byte-for-byte, do NOT base64-encode it again.** The tauri CLI already writes
`.key.pub` as a single base64 line; wrapping it in another base64 layer, or
re-typing it by hand, produces a corrupted key that fails ed25519 decoding.
Every app built with a corrupted key can never verify an update (the v1.2.0
incident: releases were correctly signed, but the embedded key was garbage, so
in-app updates failed with «The signature verification failed»).

```powershell
# Correct: the file content itself is the pubkey value.
Get-Content "$env:USERPROFILE\.tauri\tmz-studio.key.pub" -Raw
```

The release workflow runs `crates/update-verify` (minisign-verify, the same
crate the updater plugin uses) against the built installer and its `.sig`
before publishing, so a corrupted `pubkey` can no longer ship silently. You can
run the same check locally:

```powershell
cargo run -p update-verify -- "<installer>.exe" "<installer>.exe.sig"
```

## GitHub Actions secrets

In the repository settings, add:

- `TAURI_SIGNING_PRIVATE_KEY` - the contents of `tmz-studio.key`;
- `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` - the password chosen above.

Optional Authenticode signing uses `WINDOWS_CERTIFICATE` and
`WINDOWS_CERTIFICATE_PASSWORD`. The release workflow still produces a valid
minisign-signed updater without Authenticode.

## Version and tag

1. Bump the version in `src-tauri/tauri.conf.json` (and the Rust package
   version if desired).
2. Update `RELEASE_NOTES.md`.
3. Run `scripts\verify.ps1`.
4. Commit and tag `vX.Y.Z`, then push the tag.

The workflow refuses to publish if the tag does not match the Tauri version,
if the updater pubkey is still a placeholder, or if the private key secret is
missing.

## Forks

A fork must not reuse the official private key. Generate a new key, put its
public key in `src-tauri/tauri.conf.json`, change
`plugins.updater.endpoints` to the fork's release URL, and keep the new private
key in that fork's GitHub Actions secrets.

## Data safety

An update must never reset user data. The application database lives under
`%LOCALAPPDATA%\Chrysaor` (or `CHRYSAOR_APP_DIR` in development), outside the
installed program directory. Do not change that path without a versioned
migration that backs up the existing database first. The release checklist
must include the database upgrade test in `scripts\verify.ps1`.
