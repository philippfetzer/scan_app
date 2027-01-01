# Architecture

Me.Scan replaces Epson's software for one printer, the ET-2950, over the network.

## Ground rules

Every decision is measured against these five rules:

1. A page only counts as scanned once it has been checked and safely stored.
2. Existing files are never damaged or overwritten without asking.
3. Nothing is ever printed a second time automatically.
4. Documents only go to the printer whose certificate was stored during setup.
5. If the app does not know something for sure, it says so instead of reporting success.

## Crates

| Crate | Task | State |
|---|---|---|
| `printer` | Discovery, pairing, status, scanning, panel button, nozzle check | Done |
| `document` | Sessions, page clean-up, PDF and images, text recognition, drawing PDFs for printing | Done |
| `app` | Tray, windows, settings, translations | Done |
| `update` | Finding, checking and downloading releases | Done |
| `setup` | Installer and remover, one program with and without content | Done |

Everything except the user interface can be tested without a window.

## Processes

There is one executable with several modes:

| Started with | Task |
|---|---|
| nothing | Main window. A second start hands its request to the open window and brings it to the front. |
| `--tray` | Always running, without any user interface library, so it needs almost no memory. Shows the icon, waits for the panel button and rarely asks for the status. |
| `--panel` | Small window above the tray icon. Closes when it loses the focus. |
| `--push` | Scan started at the printer. Ends after one page, so the tray process stays small. |
| `--check-update` | Asks GitHub for a new version once a day and ends again. |
| `--firewall` | Sets up the firewall rule. Started with administrator rights, only when the user asks for it. |

Data is stored in `%LOCALAPPDATA%\Me.Scan`. Set `MESCAN_DATA` to use another folder for tests.

### Closing the main window

- While something runs or is not saved yet, the window asks before it closes: wait, cancel or stay open. `ui/closing.rs` needs a small window procedure for that, because `windows-reactor` cannot refuse to close. It only steps in while there is something to lose.
- The installer asks every open window to close, again and again for 60 seconds. The user sees one question, and the installer gives up by itself if the work is not done by then.
- Signing out and shutting down are never held up.
- An update is downloaded first. Then everything is checked again before the installer starts, and from there on no new scan, print or export begins.
- The window owns the running export and its cancellation token. Leaving the form does not release the close guard. Only the matching completion releases it.
- A frame or black area that was placed but not confirmed is never dropped without asking.

### Settings

`settings.json` is shared by all processes through a lock file and a revision number. After every change `settings.backup.json` gets a copy. A damaged file is kept as `settings.damaged.old.json`. Each usable value is taken over, the others come from the backup, and the app tells the user once. A file that cannot be read is not a damaged one: nothing is written, and the app does not claim that no printer is set up.

## Finding the object on the glass

`document::detect::examine_scan` looks at a reduced copy of a new scan and suggests an angle, a frame and extra room around the page. It gets the real length of the glass, so A4 and Letter are told apart. The result is stored as normal steps, so it can be undone and the original stays untouched.

This happens after the scan was stored. If it fails, the page stays as it was scanned. Until it is done the editor shows no preview, and saving, printing or editing the page finishes it first. It never replaces steps that the user has set. Later the user can switch straightening and cropping on and off separately, and each one keeps the other: a frame is carried over to the new angle.

- An object is only accepted if real edges are visible on its sides. Printed frames, bars and pictures on a page are turned down, also if text or anything else lies around a picture. After choosing "photo" or "receipt" the frame is cut anyway.
- The further a page would be turned, the more parallel lines have to agree, about two plus one per degree. The rims of a sheet count as well. A slanted signature or drawing turns nothing.
- If the visible rims fit both A4 and Letter, the page is only straightened.
- When in doubt, only lines of text are straightened and nothing is cropped. Marks outside of the edges enlarge the frame.
- `Steps::margin` adds room around the page, so corners are not lost at large angles. Older sessions have none and look the same as before.

## The `printer` crate

| Module | Task |
|---|---|
| `net` | Sockets with a total deadline and cancelling |
| `tls` | TLS through Windows, compares the certificate fingerprint before anything is sent |
| `http`, `xml`, `ipp`, `snmp`, `jpeg` | Parsers with fixed limits |
| `discovery` | Finds printers via mDNS |
| `pairing` | Setup and finding the printer again after an address change |
| `escl`, `epson` | Scanning, and freeing the scanner after a button press |
| `push_scan` | "Scan to Computer" from the printer's panel |
| `printing` | PWG raster, one job per copy, sends and watches it |
| `nozzle_check` | Prints the nozzle pattern |

Rules of the crate:

- Every reply has a size limit and a total deadline, every wait can be cancelled. Sending a print job is limited by silence instead, because the printer takes the data only as fast as it prints.
- A scan job is always closed again, whether it succeeds, fails, is cancelled or panics. The app stores the address of the job before the image is fetched, so it can close the job after a crash.
- An image is only handed over once it was decoded completely and matches the job. The crate always fetches JPEG, because a truncated JPEG can be detected. PDFs are created from the checked image.
- A print job is created empty, so its number is known before the pages are sent. Cancelling stops the transfer and the job, and success is only reported once the printer confirms it. If the state stays unclear, the crate reports `ReplyLost` and never sends a job again.
- Only button presses go through a throttle: one scan at a time, a minimum gap and a budget that refills.

`vendor/schannel` is a copy of the `schannel` crate with one change, explained in [CHANGES.md](../vendor/schannel/CHANGES.md).

## Staying small

- The tray process loads no user interface library. Everything that needs more memory for a moment, such as a scan or the search for updates, runs in a process of its own that ends again.
- Previews are decoded at the size they are shown. Windows shrinks a JPEG while reading it, so a page at 1200 dpi needs 45 MB instead of 430 MB.
- Only covers that are visible are loaded, one after the other.
- Print previews have one active decoder. If the file, colour setting or password changes, the old result is discarded and only the latest request is drawn. Printing a document requires a current preview of a file or session with 1 to 200 pages.
- While everything works, the tray looks after the printer every five minutes. If the printer is off, the pauses grow from 20 seconds to five minutes. A network change or waking up starts again with 20 seconds.
- The installer leaves out parts of the Windows App Runtime that Me.Scan never loads, see `archive.rs`, and stores the rest compressed. Windows unpacks the files while loading them.
- The C runtime is part of the programs, nothing else has to be installed.

## Technology choices

| Topic | Choice | Reason |
|---|---|---|
| User interface | `windows-reactor` (WinUI 3) | Real Windows controls, follows light and dark. Still a preview, so the version is pinned and the interface stays separate. |
| Encryption | Windows TLS via `native-tls` | No second TLS library, small executable |
| PDFs | `lopdf` | One library for creating, appending and encrypting. The scanned JPEG goes into the file without encoding it again. |
| Text recognition | `Windows.Media.Ocr` | Works offline. Windows offers no Hindi, Tesseract may follow. |
| Reading PDFs for printing | `Windows.Data.Pdf` | Part of Windows |
| Printing | IPP with PWG raster | Same path as status and nozzle check, full control over the job |
| Translations | Text files with `key = text` | Easy to edit. A test compares all languages. Texts avoid plurals. |
| Dates, numbers, sorting, time zones | Windows | Follows the user's settings |

## Languages, formats and time zones

- English, Simplified Chinese, Japanese, Korean, German, French, Spanish, Brazilian Portuguese, Italian and Hindi. The app follows the Windows display language, falls back to English and can be set to another language.
- Dates, times, numbers and percentages follow the Windows **region**, not the language. Dates in file names are always written as 2026-12-29.
- New timestamps include their UTC offset. A locked sequence orders new changes. Older records fall back to their previous timestamp until edited.
- Printer errors are recognised by code, never by text.
- Every view must cope with text that is 40 percent longer than in English.

## Storage

After validation, Me.Scan flushes and publishes the original under a new page ID. The atomic swap of session.json commits the change. session.bak mirrors the latest commit when possible. A missing or damaged index, orphaned pages, images that are gone and older redaction masks trigger review. The previous manifest format is read on demand. A newer primary schema stops recovery.

If the manifest cannot be written, the image stays on disk. Another attempt with the same scan uses it again, otherwise it is found when the session is opened. A complete image that still has its temporary name is found as well. The counter `order` only sorts the list: if it is damaged, it continues after the highest number of all sessions. Sessions that cannot be opened stay in the list, `Summary::problem` holds the reason. A new session without a page removes its folder when it is closed.

Removal and replacement only change membership in the manifest. Removed originals stay on disk until the entire session is deleted. Export jobs capture their session, its data and the keep option. Deleting renames the folder first, so a session is gone completely or not at all. Automatic deletion requires an unchanged editor, matching disk state and only recognised files.
