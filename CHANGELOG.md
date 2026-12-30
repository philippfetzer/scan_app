# Changelog

All notable changes are listed here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), versions follow [Semantic Versioning](https://semver.org).

## [Unreleased]

### Fixed

- A sheet as large as the glass is now also straightened if it lies more than 8 degrees crooked, and cut to exactly A4 or Letter. A printed frame on the page is not mistaken for its rim.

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

[Unreleased]: https://github.com/philippfetzer/scan_app/compare/v1.0.0...dev
[1.0.0]: https://github.com/philippfetzer/scan_app/releases/tag/v1.0.0
