# Me.Scan review of 1.0.3

The starting point was `dev` at `75d85ad`. Five passes used the source, synthetic documents, the printer simulator and local Windows builds. The results below describe the changes on the review branch.

## Code and correctness

| Finding | Change and check |
|---|---|
| TIFF traversal could accept a cycle, a truncated list or a preview as a real page. A single image could be requested at any page number. | Require a terminated, bounded directory chain. Check the [BigTIFF header and field layout](https://libtiff.gitlab.io/libtiff/specification/bigtiff.html) and reject invalid page numbers. Tests cover both byte orders, cycles, previews and missing terminators. |
| Date suggestions accepted impossible calendar days. OCR positions used the horizontal scale for both axes even after rounding. | Check month lengths and leap years, continue to the next valid date, and scale each coordinate separately. |
| Two paths for reading originals applied different checks. | Both paths validate page identifiers and use the same bounded read. A regression test tries to read outside the session. |

## Security and privacy

| Finding | Change and check |
|---|---|
| A thumbnail from before a redaction could remain visible or arrive late. A backup may also predate the mask. | Compare the first page including all steps when receiving and displaying covers. Hide covers pending recovery review. Clear the editor image immediately on redaction. Tests exercise delayed covers and recovery. |
| The tray and window could overwrite each other's highest accepted release, and an unsuccessful write could go unnoticed. | Serialize changes using a separate lock file, reread the state under the lock and require persistence before downloading. Tests race eight releases against a session change and preserve an unreadable record. |
| A new pairing result could be compared only with a former printer. | Check the currently paired certificate first. Tests cover both connected and disconnected states. |
| Some readers allocated based on an unchecked file or a separate path lookup. Stored dimensions also influenced preview memory. | Bound reads on the opened file and validate dimensions before rendering. Tests cover oversized indexes and settings, malformed dimensions and unsafe extensions. See [limits](security.md#incoming-data). |

The review also covered the printer certificate check, retry decisions, panel listener, installer file handling and signed update flow. The tests use simulated devices and temporary installation directories. The local Schannel patch is outside the advisory scan.

## Performance, CPU and memory

An ARM64 microbenchmark used the optimized `checked` profile, one synthetic RGB image of 4960 by 7016 pixels and eleven successive 180-degree rotations. The timer covered only the render call. The process measurements include startup and image allocation.

| Measurement | Before | After |
|---|---:|---:|
| Median time per rotation | 50.14 ms | 9.30 ms |
| Peak process working set | 204.6 MiB | 105.0 MiB |
| Process CPU time for the run | 578 ms | 125 ms |

The half-turn reverses complete RGB pixels in place. A test compares the result with the reference rotation and checks buffer reuse. Other changes skip mask preparation on unredacted previews, avoid an RGB copy for OCR, reduce large uncropped images for name suggestions, and use a set for matching originals during recovery. The rotation measurement applies only to that operation.

## Responsiveness and user experience

- Password or file changes invalidate the old print sheet immediately. One decoder processes the latest outstanding preview. The print button waits for a valid sheet and page count. Tests cover stale results and the page limit.
- Printing a file used to reopen its path without checking whether the contents still matched the preview. The preview keeps a SHA-256 digest. The print worker checks the same bytes it renders and stops if they differ. A regression test replaces the selected image between preview and print.
- Opening unrelated tabs avoids scanning session indexes. A failed editor preview shows an error instead of continuing to indicate loading. Removed and replaced pages release their thumbnails.
- An isolated ARM64 build opened a session with three synthetic 2480 by 3508 pixel pages. Across three runs, including two with the final build, a window handle appeared in 370 to 539 ms. This measures window creation only. After settling, the working set was 140 to 148 MiB, private memory 72 to 78 MiB and the peak working set 147 to 162 MiB. Process CPU time advanced by 0 to 94 ms over ten idle seconds. The window responded and closed normally each time.

## Failure handling

- A complete temporary JPEG could be the only trace of a first panel scan. The list now discovers it, and opening validates it under the session lock before recovery. Incomplete files cannot become confirmed pages.
- Automatic deletion stops on late complete scans, unfamiliar entries and directories masquerading as session files. Startup cleanup checks the full deleted-session naming pattern.
- Leaving an export form no longer drops the close and update guard. Cancellation is checked between page operations and before publication. Files already published stay on disk. A cancellation during print preparation stops the first copy as well.
- Tests cover lost metadata, interrupted storage, stale export completions, late files, cancellation and repeated close requests.

## Verification and limits

The full workspace ran in the `checked` profile on native ARM64 and emulated x64. The changed app and document suites ran again after the last edits. On each architecture, 127 app and document tests and 95 printer, setup and update tests passed. The ignored memory helper runs as a subprocess of the memory test. Formatting, Clippy with warnings denied, repository checks and cargo-deny passed. Duplicate transitive versions remain for miniz_oxide, syn, weezl and windows-link.

A separate Windows OCR check used a synthetic page with a visible heading and a second line. The second line was recognized before masking and absent from both file name suggestions and the words passed to PDF creation after masking. The heading stayed readable.

No physical printer, administrator installation, actual update rollout, native x64 hardware or extended battery test was used. Large exports still accumulate encoded pages in memory. The editor still performs some file operations synchronously.
