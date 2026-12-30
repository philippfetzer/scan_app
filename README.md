<p align="center"><img src="docs/logo/app.svg" width="112" alt="Me.Scan logo"></p>

<h1 align="center">Me.Scan</h1>

<p align="center">Status, scanning and printing for the Epson ET-2950 on Windows, without Epson's software.</p>

<p align="center"><img src="docs/screenshots/home.webp" width="760" alt="Start page with ink levels and recent scans"></p>

> Me.Scan is an independent project. It is not made, endorsed or supported by Epson. "Epson" is a trademark of Seiko Epson Corporation and only used here to name the supported printer.

## What it does

- **Scan** documents page by page, save every page right away and continue an unfinished session later
- **Correct** crooked pages and cut them to their real size automatically, with the original always one click away
- **Clean up** pages: crop, rotate, white background, brighten, redact, detect blank pages
- **Save** as PDF or image, merge into a new copy of an existing PDF, searchable text
- **Scan to Computer** from the printer's own panel button
- **Copy and print** PDFs and images
- **Show** ink levels, paper and warnings from a small tray icon
- Ten languages, native on x64 and ARM64, light and dark
- **Small**: a 15 MB download, about 20 MB on the drive and 4 MB of its own memory while it waits in the tray

<p align="center"><img src="docs/screenshots/editor.webp" width="760" alt="A scan that was straightened and cut to A5"></p>

## Installing

1. Download the installer from the [latest release](https://github.com/philippfetzer/scan_app/releases/latest): `x64` for Intel and AMD, `arm64` for Snapdragon.
2. Start it. The installers have no Windows certificate yet, so SmartScreen warns about an unknown publisher: choose **More info → Run anyway**.
3. Me.Scan opens, finds the printer and is ready.

New versions are offered inside the app. To remove it, use **Settings → Apps → Installed apps**. Your scans are kept. The licences of all libraries are in `THIRD-PARTY.txt` in the program folder.

The [roadmap](docs/roadmap.md) shows what is done and what comes next.

## Supported devices

| | |
|---|---|
| Printer | Epson ET-2950, connected to the network. No USB, no other models. |
| Windows | Windows 11, x64 or ARM64 |

## Privacy

Documents travel only between your printer and your PC, over an encrypted connection to the one printer you paired. Me.Scan has no account, cloud service or tracking. Once a day it asks GitHub for a new version, which can be switched off. A destination folder may sync through Windows or another app. Working sessions contain the unredacted scans. A PDF password protects only the exported PDF. See [security](docs/security.md) for details and limits.

## Building from source

You need [Rust](https://rustup.rs) and the Visual Studio Build Tools with the C++ workload. The right Rust version is installed automatically. Tests also need Python 3 with the standard ssl module on PATH for the local certificate server.

```powershell
cargo build
cargo test --profile checked
```

To build your own installer in `target\package`, also with Python on PATH:

```powershell
.\tools\package.ps1
```

The tests run against a simulated printer, so no device is needed.

To try the library with your own ET-2950 (this never prints and never saves an image):

```powershell
cargo run --example device -- find
```

## Documentation

- [Architecture](docs/architecture.md): how the parts fit together
- [Protocol](docs/protocol.md): how the ET-2950 is addressed over the network
- [Security](docs/security.md): what is protected, how, and where the limits are
- [Roadmap](docs/roadmap.md): stages and progress
- [Releasing](docs/releasing.md): versions, release steps and updates
- [Contributing](CONTRIBUTING.md) and [reporting vulnerabilities](SECURITY.md)

## Licence

[MIT](LICENSE). The bundled copy of `schannel` has its own [MIT licence](vendor/schannel/LICENSE.md).
