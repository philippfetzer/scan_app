# Roadmap

Each stage ends with something that works. Stages 0 to 7 are part of 1.0.

| Stage | Content | State |
|---|---|---|
| 0 | Prototype for the open technical questions | Done |
| 1 | Printer library | Done |
| 2 | Scanning and sessions | Done |
| 3 | Page clean-up | Done |
| 4 | PDF export and text recognition | Done, Hindi recognition open |
| 5 | Tray and panel button | Done |
| 6 | Copying, printing, maintenance | Done, printing from the app not tried on paper yet |
| 7 | Installer, updates, all ten languages | Done |
| 8 | Splitting photos, book pages | After 1.0 |

## Stage 0: results

Measured on an ARM64 PC with Windows 11. The x64 build ran emulated.

| Goal | Result |
|---|---|
| Tray needs at most 10 MB of its own memory | 1.4 MB (x64 emulated 9.4 MB) |
| Tray causes no measurable load when idle | 0 ms of processor time in 90 s |
| Window opens within 1.5 s | 0.24 to 0.35 s (x64 emulated 0.3 to 0.8 s) |
| Unknown certificate receives no data | 0 bytes on all three ports |
| All ten languages display correctly | Yes |
| Text recognition for Hindi | Possible with Tesseract, below 1 % wrong characters on artificial pages |
| Printing a page with PWG raster | Size, margins, colours and text correct |

## Stage 1: results

- 30 of 30 scans on the real device succeeded with all three resolutions, 6 deliberate cancels returned within 0.2 s.
- All three targets of the panel button work, 20 to 25 s from the press to the checked image.
- Printer off, paper missing and an open menu on the panel were tried on the real device.
- 12 parsers were fuzzed for five minutes each without a crash.

Not checked yet: waking the printer from sleep mode, and a real x64 PC.

## Stage 2: scanning and sessions

Window with session list, page strip, preview and "Scan next page".

- Stopping at any point while saving never loses a confirmed page.
- A damaged session file can be restored with all pages.
- 200 pages at 300 dpi stay fluid.
- A full disk never destroys a stored page.
- Times and order stay correct after daylight saving changes, travel and a wrong clock.

## Stage 3: page clean-up

Straighten, crop, rotate, brighten, remove spots, reduce show-through, redact, detect blank pages. All steps can be undone and applied to all pages. Clean pages must not get worse.

## Stage 4: PDF export

New PDFs, appending, searchable text, three sizes, PDF/A or password.

- An independent program confirms PDF/A and AES-256.
- Interrupting an append leaves the original unchanged.
- A redacted word cannot be found in text, images, metadata or file name.

## Stage 5: tray and panel button

Tray panel, notifications, scanning by panel button, optional start with Windows. After sleep, a network change or a new printer address the button works again within 60 seconds. Nothing listens in foreign networks.

## Stage 6: copying, printing, maintenance

Copies, both sides of an ID card on one sheet, printing PDFs and images, two-sided printing, nozzle check, instructions for refilling and cleaning. Lost connections and missing paper never cause a second print.

## Stage 7: installer and finish

All ten languages, installers for both platforms, first setup, [updates](releasing.md#updates), full use with keyboard and screen reader. Uninstalling keeps the sessions unless the user decides otherwise.

## Not planned

Other printers, USB, cloud services, fax, and resetting the maintenance box counter.
