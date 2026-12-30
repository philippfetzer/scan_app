# Releasing

## Versions

Versions follow [Semantic Versioning](https://semver.org). The number is set in one place only, `version` in the root `Cargo.toml`. Tags are named `v1.2.3`.

## Steps

Everything runs on the maintainer's PC. The project does not use GitHub Actions, so nothing is checked unless somebody runs it.

1. On a branch from `dev`: set the version, complete `CHANGELOG.md`, check https://rustsec.org for `schannel`, merge into `dev`.
2. Run `tools\check.ps1 -Pdf`. If everything passes, open a pull request from `dev` to `main` and merge it with a merge commit.
3. Check out the merge commit and run `tools\release.ps1`. It stops unless this is the latest commit of `main` on GitHub without local changes, runs all checks again and builds the installers for both platforms, the checksums and the release page into `target\release-build`, without anything from earlier builds.
4. Read all changes since the last release, `release.ps1` names the command. Whoever can write to GitHub could have added something, and the signature vouches for it.
5. Try the installers from `target\release-build\package`: install, update over the previous version, remove. `tools\test-installer.ps1` does this on a PC or virtual machine without Me.Scan. Start the update with the program folder as working folder, as the app of 1.0.0 and 1.0.1 does.
6. Sign `update.json` with the first key:
   `cargo run -p update --example key -- sign <key file> <folder>\update.json`
   This also checks that the installers in the folder match the list.
7. Tag the merge commit, create a **draft** release with all files, download it again and compare it with `SHA256SUMS.txt`.
8. Publish. From then on the tag and the files are immutable. A mistake is fixed with a new, higher version, never by replacing files or by deleting the release: apps refuse a list that is older than one they have seen.

Every step that changes `main`, a tag or a release needs the maintainer's explicit go.

Between releases, run `cargo deny check` about once a month to hear of new vulnerabilities in the released version.

## What goes into an installer

`tools\package.ps1` builds one installer and refuses to pack

- a file of the Windows App Runtime that is not in `crates/setup/runtime.txt` or has another checksum. The build downloads the runtime without checking it, this list does,
- programs that contain the user name or the home folder of this PC, or that need the Visual C++ runtime,
- a library without a licence text.

If a new version of `windows-reactor-setup` brings a new runtime, delete `%LOCALAPPDATA%\windows-reactor-setup` and run `tools\renew-runtime.ps1`. It loads the runtime again, checks Microsoft's signature on every library and rewrites the list. Read the difference before committing it. If file names have changed, `REQUIRED` in `archive.rs` may need the same change.

## Release page

Short overview, then "New", "Fixed", "Known issues", requirements and installation. Files:

| File | Content |
|---|---|
| `MeScan-<version>-x64-setup.exe` | Installer for x64 |
| `MeScan-<version>-arm64-setup.exe` | Installer for ARM64 |
| `update.json`, `update.json.sig` | Used by the update function. Without a signature the app ignores the release. |
| `SHA256SUMS.txt` | Checksums |
| `THIRD-PARTY.txt` | Libraries and their licences, also part of the installation |

The first releases are not signed with a Windows certificate, so Windows SmartScreen shows a warning. The release page explains it.

## Updates

**For the user**

- The app asks GitHub for a new release at most once a day. This can be switched off.
- A new release appears as a notification and in the app. "Install" loads and starts it, Windows asks once for administrator rights. "Skip" hides this version.
- No update starts during a scan or print. Open sessions are saved first and reopened afterwards.

**Protection**

- `update.json` lists version, day of the release, platform, size and SHA-256 of every file and is signed with an Ed25519 key. The public key is built into the app, together with a spare one.
- The private keys are **not** stored on GitHub. A stolen GitHub account is not enough to ship a false update.
- The app installs only if signature, size and checksum match and the version is newer. The file is checked and locked right before it starts, in a place other accounts cannot change. The app starts exactly this file, even if somebody redirects the folder in the meantime.
- The app remembers the highest version it has seen. An older list, even with a valid signature, is reported as a failed check and not as "up to date". The installer refuses to replace a newer version during an update.
- A list has no end date, because then a year without a release would look like an attack. So whoever controls the GitHub account can hide a release from apps that have not seen it. The settings therefore show the day of the latest known release, and say so if no search has worked for 30 days.
- This does not protect the first download. Whoever controls the GitHub account can offer another file there, together with matching checksums.
- Connections to the internet use the normal certificate check of Windows, not the copy in `vendor/schannel`.

**Keys**

The first key signs releases, the second one is the spare. A key file is encrypted by Windows for one account on one PC. A plain copy of it is worthless after a new Windows installation, and without any key the installed apps can never be updated again. So both keys need a backup that opens anywhere:

1. `cargo run -p update --example key -- backup <key file> <backup file>` asks for a passphrase twice. Do this for both keys, in a normal console window.
2. Store the backups on two separate media outside this PC, and the passphrase apart from them, for example on paper.
3. Try each backup: `cargo run -p update --example key -- restore <backup file> <new key file>` has to print "restored" and the public key from `KEYS` in `crates/update/src/lib.rs`. Delete the new key file afterwards.
4. Delete the key file of the spare key from the PC. It is not needed for releases, and a thief must not find both.

The backup is a text file with PBKDF2-HMAC-SHA512 and AES-256-GCM, described in `crates/update/examples/key.rs`, so it can be opened without this program as well.

Every program that runs under the maintainer's account can use the key file of the first key, including the build scripts of all dependencies. Keeping it on a USB drive that is only connected for step 6 closes most of this gap.

- **First key lost:** restore the backup. If that fails, sign the next release with the spare key. All installed apps accept it.
- **First key stolen:** create a new key, replace the stolen one in `KEYS`, sign that release with the spare key and publish it soon. Apps that have not been updated still trust the stolen key, but a false update also needs access to the GitHub account, so change its password first.
- After using the spare key, add a new spare to `KEYS` in the same release.

**If something goes wrong**

- No network: try again the next day without a message.
- Check failed: delete the file, tell the user, install nothing.
- Installation interrupted: the old version keeps working. After a power failure in the short moment between both versions, starting an installer again brings it back.
