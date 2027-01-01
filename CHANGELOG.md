# Changelog

All notable changes are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), versions follow [Semantic Versioning](https://semver.org).

## [Unreleased]

## [1.0.4] - 2027-01-01

Me.Scan now recovers more interrupted scans, protects redactions in previews and checks that the file you print is the one you previewed.

### Fixed

- The first scan from the printer can be recovered after power loss even if it still has a temporary name and the session has no index yet. Automatic deletion stops when a late scan or an unfamiliar entry is present.
- Redacting a page clears the old preview. The overview hides covers awaiting recovery review and rejects outdated thumbnails.
- Closing or updating the app still waits for an export after the user has left its form. Cancelling during preparation also stops the first print copy.
- Print waits for a valid current preview and stops if the selected file has changed. Broken TIFF page lists are rejected and a preview inside a BigTIFF is skipped correctly.
- The tray and the window preserve each other's update information. A damaged or unwritable update record blocks the download.
- Suggested file names skip impossible calendar dates.

### Changed

- Turning a page upside down reuses its image buffer. Text recognition, previews and switching tabs do less work and use less memory.
- Settings, session indexes and scan files have size limits. Oversized files stay on disk.

### Known issues

- Printing, copying and cancelling were tested against a simulated printer. On paper, only the prototype was tried.
- After pairing with version 1.0.0, the printer may respond to its panel button about 30 seconds late. Switching the printer off and on once helps.
- Other devices on the same network can imitate a press of the panel button. The page stays on this PC and Me.Scan shows a notification.
- Text recognition is unavailable for Hindi.
- The panel button requires a network that Windows treats as private.

## [1.0.3] - 2026-12-31

Corrections and faster pages after a second review and security audit.

### Changed

- Cleaning up pages is several times faster, for the preview, for saving and for printing. At 1200 dpi this used to take seconds per page.
- A new page appears sooner, and the window no longer stops for a moment if something is changed right after a scan.
- Removing specks from black and white pages needs far less memory.
- The list of scans starts with the latest 48. “Show more” brings the next ones.

### Fixed

- “Straighten” and “Cut to size” no longer use the picture of the page shown before if another page was just selected.
- Switching one of these two corrections on or off keeps the other one, also if it was set by hand.
- A TIFF file that starts with a small preview is printed with its real page.
- After another printer was connected, the state, ink levels and warnings of the former one no longer appear.
- Removing Me.Scan also finishes if its folder is open in another program.
- No notice about a blank page appears any more after continuous scanning was switched off.

### Security

- Adding pages to a PDF also removes scripts, actions that start programs, and attached files that are stored in an unusual way, and says so before.

### Known issues

- Printing, copying and cancelling were tested against a simulated printer. On paper, only the prototype was tried.
- After it was connected with version 1.0.0, the printer may answer the button on the printer about 30 seconds late. Switching the printer off and on once helps.
- Other devices in the same network can still imitate a press of the button on the printer. The page then stays on this PC, and a notice appears.
- Text recognition is not available for Hindi.
- The button on the printer needs a network that Windows treats as private.

## [1.0.2] - 2026-12-30

This version repairs updating from inside the app.

### Fixed

- Updating from inside the app works again if Me.Scan was opened from the start menu. Before, the installer said that Windows prevented a change, and the old version stayed.

### Known issues

- Printing, copying and cancelling were tested against a simulated printer. On paper, only the prototype was tried.
- After it was connected with version 1.0.0, the printer may answer the button on the printer about 30 seconds late. Switching the printer off and on once helps.
- Other devices in the same network can still imitate a press of the button on the printer. The page then stays on this PC, and a notice appears.
- Text recognition is not available for Hindi.
- The button on the printer needs a network that Windows treats as private.

## [1.0.1] - 2026-12-30

Corrections after a complete review and a security audit. An update is recommended for everybody.

### New

- Printing can be cancelled while pages are still being sent, and the app shows what the printer is doing in the meantime.
- The licences of all libraries are part of the installation.
- The settings show the day of the latest release, and say so if the search for updates has not worked for a long time.
- Me.Scan warns if a device with a different certificate than the disconnected printer is connected. The settings show the beginning of the certificate's fingerprint.

### Changed

- Me.Scan asks before it closes while something is running or not saved yet, also during an update.
- Pages are no longer added to a PDF if that would remove its restrictions or its second password.
- Adding pages to a PDF leaves out scripts, actions that start programs, and attached files, and says so before. Web links stay.
- Exported JPEGs, and PDFs in the best quality, no longer contain comments or other data around the picture.
- A hint appears for passwords with fewer than 8 characters.
- Hands-free scanning stops after a blank page.
- Disconnecting the printer also switches off scanning from the printer.
- The search for printers says if several printers or unusually many devices answer.
- Scans started at the printer: 30 in a row, then one per minute.
- Clearer and more consistent texts in all ten languages. Percentages follow the Windows region.

### Fixed

Scans and documents

- A sheet as large as the glass is now also straightened if it lies more than 8 degrees crooked, and cut to exactly A4 or Letter. A printed frame on the page is not mistaken for its rim.
- Pages with a picture and text are no longer cut to the picture.
- A scan is stored before it is straightened and cut, so a failure there can no longer lose it.
- Damaged or partly lost sessions repair themselves. Those that cannot be opened stay in the list and say why, and lost pages are counted.
- Deleting a session removes all of it or nothing.
- A frame or black area that was not confirmed is no longer dropped silently.
- Black areas leave no trace of what was under them. Before, faint shadows could remain in the pixels around them.
- A manipulated PDF can no longer fill the memory or end the app when pages are added to it, and large pictures need far less memory when printed.
- An unexpected fault in the background ends with a message instead of closing the app.
- Unfinished files that a power failure left in the target folder are removed after a day.
- Saved JPEGs contain their resolution, and saving works in folders with very long paths.

Printing and the printer

- Long print jobs are no longer cut off, not even while the printer waits for paper.
- With several copies, the app waits for the printer between copies and says how many were printed if something goes wrong.
- Printing a TIFF file prints all of its pages. The print view says why a PDF cannot be shown.
- A cancelled copy is no longer printed.
- A short network drop during a scan no longer starts a second scan.
- The printer is found again even if another device has taken its old address, and forged replies can no longer hide it.
- Connecting the printer works again right after it was disconnected or connected from another PC.
- Silent devices in the network no longer keep the app from finding the printer again.
- Other devices can no longer flood the screen with notices about the button on the printer, or hide the notice about a scan.
- Away from home the tray searches for the printer less often.
- Warnings about ink and the maintenance box are no longer repeated when a reply gets lost, and notices for the button on the printer appear in time.

The app

- Damaged settings are repaired as far as possible instead of being lost, and the printer stays set up.
- Windows always fit on the screen, and the small panel has room for large text.
- Starting Me.Scan again brings the open window to the front.
- Screen readers read out page numbers and the handles of a frame.
- The settings explain why the printer cannot find this PC in a public network.
- Me.Scan no longer crashes while closing after it has drawn a PDF. This was not limited to the x64 version on ARM64.

Installation and updates

- Installing works again after an interrupted removal or update.
- Files in the program folder that do not belong to Me.Scan are no longer deleted.
- Removing also deletes the automatic start of all signed-in users.
- After an administrator confirmed the installation for somebody else, Me.Scan no longer starts in the wrong account.
- Clear messages if Me.Scan is open for another user, another installation is running, or a newer version is installed.
- The installer that was checked is exactly the one that starts, even if somebody redirects its folder in between.
- The daily search for updates reports a list of releases that fails the security check.
- An outdated list of releases is reported instead of "This is the latest version".

### Known issues

- Printing, copying and cancelling were tested against a simulated printer. On paper, only the prototype was tried.
- Installing, updating and removing were not tried again by hand with this version. If an update fails, download the installer from this page.
- After it was connected with version 1.0.0, the printer may answer the button on the printer about 30 seconds late. Switching the printer off and on once helps.
- Other devices in the same network can still imitate a press of the button on the printer. The page then stays on this PC, and a notice appears.
- Text recognition is not available for Hindi.
- The button on the printer needs a network that Windows treats as private.

## [1.0.0] - 2026-12-30

The first release: everything the Epson ET-2950 can do over the network, in one small Windows app.

### New

- **Scan** page by page. Every page is saved right away, and an unfinished session can be continued at any time.
- **Automatic correction**: crooked pages are straightened, and receipts, cards and photos are cut to their real size. The original stays untouched.
- **Edit**: crop, rotate, white background, brightness, contrast, greyscale, black and white, and redact for good.
- **Save** as PDF with searchable text, as PDF/A, with an AES-256 password, or as images. Append to a copy of an existing PDF.
- **Scan to Computer** with the button on the printer, as JPEG, PDF or with a preview on the PC.
- **Copy** pages and both sides of an ID card, **print** PDFs, images and scans.
- **Ink levels**, paper, maintenance box and nozzle check, with a warning before something runs out.
- A tray icon that needs almost no memory, light and dark, ten languages, native on x64 and ARM64.
- **Updates** that are offered in the app and only installed after their signature was checked.

### Known issues

- The automatic correction was developed with artificial pages. If it is wrong, switch it off for the page next to the preview.
- Copying and printing from the app were tested against a simulated printer. On paper, only the prototype was tried.
- Text recognition is not available for Hindi.
- The button on the printer needs a network that Windows treats as private.
- The x64 version on an ARM64 PC can crash while closing after it has drawn a PDF. Use the ARM64 version there.

[Unreleased]: https://github.com/philippfetzer/scan_app/compare/v1.0.4...dev
[1.0.4]: https://github.com/philippfetzer/scan_app/compare/v1.0.3...v1.0.4
[1.0.3]: https://github.com/philippfetzer/scan_app/compare/v1.0.2...v1.0.3
[1.0.2]: https://github.com/philippfetzer/scan_app/compare/v1.0.1...v1.0.2
[1.0.1]: https://github.com/philippfetzer/scan_app/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/philippfetzer/scan_app/releases/tag/v1.0.0
