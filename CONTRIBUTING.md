# Contributing

Everything in this repository is in English: code, comments, commits, issues, pull requests and documentation. Only the app's translations are in other languages.

## Branches

| Branch | Purpose |
|---|---|
| `main` | Released versions only. Every release is a tag on this branch. |
| `dev` | Base for development. Always builds and passes all checks, and is always fit to be read by anyone. |
| `feat/…`, `fix/…`, `docs/…`, `chore/…` | One change each, branched from `dev` |

Nobody pushes to `main` or `dev` directly. Every change arrives through a pull request:

| From → to | Merge type |
|---|---|
| Working branch → `dev` | Squash, then delete the branch |
| `dev` → `main` (release) | Merge commit |
| Urgent fix, branched from `main` → `main` | Merge commit, then merge `main` back into `dev` right away |

Everything that reaches GitHub counts as public, on every branch and in every commit, because the history stays:

- No device data, scans, private notes or secrets. `check_repository.py` looks for the most common cases.
- Every commit on `dev` is one finished change with a clear message. Code, documentation and changelog agree with each other.
- Unfinished work stays on its own branch and is pushed only when it is just as clean.

Worktrees keep changes apart. Put them next to the repository, not inside it:

```powershell
git worktree add ../scan_app-feat-name -b feat/name dev
```

## Commits

Commit messages and pull request titles follow [Conventional Commits](https://www.conventionalcommits.org), for example `feat: detect blank pages` or `fix: keep scanning after a lost connection`. Use your GitHub noreply address as author.

## Before opening a pull request

```powershell
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --profile checked
python tools/check_repository.py
```

If dependencies changed, also run `cargo deny check` ([cargo-deny](https://github.com/EmbarkStudios/cargo-deny)). `tools\check.ps1` runs everything for x64 and ARM64. The project does not use GitHub Actions: checks, builds and releases always run locally, so please say in the pull request what you ran. A change to `windows-reactor` can bring new runtime files, see [Releasing](docs/releasing.md#what-goes-into-an-installer).

- New behaviour comes with tests, including the ways it can fail.
- User-visible changes get a line under "Unreleased" in the [changelog](CHANGELOG.md).
- Do not copy code from SANE (GPL) or other sources with incompatible or missing licences.

## Private data

The history of this repository is public and permanent. Never commit real documents, scans, serial numbers, network addresses, certificates or fingerprints of real devices. Captures from a printer must be anonymised first. The keys in `crates/printer/tests/data` were created for the simulator and protect nothing.

## Testing with a real printer

The simulator covers the normal work. Changes to `crates/printer` should also be tried on a real ET-2950, see [`examples/device.rs`](crates/printer/examples/device.rs). The nozzle check uses paper and ink, so never run it without asking the owner of the printer.
