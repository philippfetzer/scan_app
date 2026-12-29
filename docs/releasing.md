# Releasing

## Versions

Versions follow [Semantic Versioning](https://semver.org). The number is set in one place only, `version` in the root `Cargo.toml`. Tags are named `v1.2.3`.

## Steps

Everything runs on the maintainer's PC. The project does not use GitHub Actions.

1. On a branch from `dev`: set the version, complete `CHANGELOG.md`, check https://rustsec.org for `schannel`, merge into `dev`.
2. Run `tools\check.ps1 -Pdf`. If everything passes, open a pull request from `dev` to `main` and merge it with a merge commit.
3. Check out the merge commit and run `tools\release.ps1`. It builds the installers for both platforms, the checksums and the release page into `target`.
4. Try the installers: install, update over the previous version, remove. `tools\test-installer.ps1` does this on a PC or virtual machine without Me.Scan.
5. Sign `update.json` with the offline key:
   `cargo run -p update --example key -- sign <key file> <folder>\update.json`
   This also checks that the installers in the folder match the list.
6. Tag the merge commit, create a **draft** release with all files, download it again and compare it with `SHA256SUMS.txt`.
7. Publish. From then on the tag and the files are immutable. A mistake is fixed with a new version, never by replacing files.

Every step that changes `main`, a tag or a release needs the maintainer's explicit go.

## Release page

Short overview, then "New", "Fixed", "Known issues", requirements and installation. Files:

| File | Content |
|---|---|
| `MeScan-<version>-x64-setup.exe` | Installer for x64 |
| `MeScan-<version>-arm64-setup.exe` | Installer for ARM64 |
| `update.json`, `update.json.sig` | Used by the update function. Without a signature the app ignores the release. |
| `SHA256SUMS.txt` | Checksums |
| `THIRD-PARTY.txt` | Libraries and their licences |

The first releases are not signed with a Windows certificate, so Windows SmartScreen shows a warning. The release page explains it.

## Updates

**For the user**

- The app asks GitHub for a new release at most once a day. This can be switched off.
- A new release appears as a notification and in the app. "Install" loads and starts it, Windows asks once for administrator rights. "Skip" hides this version.
- No update starts during a scan or print. Open sessions are saved first and reopened afterwards.

**Protection**

- `update.json` lists version, platform, size and SHA-256 of every file and is signed with an Ed25519 key. The public key is built into the app, together with a spare one.
- The private keys are **not** stored on GitHub. They lie on the maintainer's PC, encrypted by Windows for that account, and need a backup. A stolen GitHub account is not enough to ship a false update.
- The app installs only if signature, size and checksum match and the version is newer. The file is checked right before it starts, in a place other accounts cannot change.
- Connections to the internet use the normal certificate check of Windows, not the copy in `vendor/schannel`.

**If something goes wrong**

- No network: try again the next day without a message.
- Check failed: delete the file, tell the user, install nothing.
- Installation interrupted: the old version keeps working.
