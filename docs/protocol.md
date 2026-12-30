# Protocol notes for the Epson ET-2950

How Me.Scan talks to the printer. Everything here was observed on a real ET-2950 in December 2026 unless noted otherwise. Parts marked "undocumented" are not published by Epson and may change with a firmware update.

## Ports

| Port | Protocol | Use |
|---|---|---|
| 443 TCP | HTTPS | eSCL scanning |
| 631 TCP | IPP over TLS | Status and print jobs |
| 1865 TCP | TLS, undocumented | Epson's scan session, only used to free the scanner |
| 161 UDP | SNMP | Maintenance box level |
| 5353 UDP | mDNS | Discovery |
| 2968 TCP and UDP **on the PC** | Undocumented | "Scan to Computer" |

All three encrypted ports offer TLS 1.3 and use the same self-signed certificate. That makes its fingerprint suitable for recognising the printer.

## Discovery

The printer answers mDNS queries for `_uscans._tcp.local` with its address, model and a UUID. The UUID helps to find the printer again after an address change. It is never used as proof of identity.

After power-on it takes about a minute until the printer answers again. For a while it may accept connections but reject requests with 404.

## Status over IPP

- `Get-Printer-Attributes` returns the state, the reasons for it, ink levels as an estimate, and loaded paper.
- **Missing paper is not an error state.** The printer stays `idle` and accepts jobs. Only the reason `media-empty-report` appears and `media-ready` is missing.
- After a nozzle check the panel may still be busy although the printer reports `idle`.

## Printing over IPP

The printer offers `Print-Job`, `Create-Job`, `Send-Document`, `Cancel-Job` and `Get-Job-Attributes`. It takes one document per job, ignores `copies` and reports a limit of 120 seconds for a job that waits for its document.

1. `Create-Job` returns the job number. Nothing is printed yet.
2. `Send-Document` with `last-document` sends the pages as PWG raster. The printer takes large jobs only as fast as it prints.
3. `Get-Job-Attributes` on a second connection returns the state, already while the pages are being sent. `Cancel-Job` ends the job at any time.

- `Print-Job` is only used if the printer does not offer `Create-Job` or clearly refuses it. After an unclear answer nothing else is tried. If a connection breaks while the pages are being sent, the job is cancelled and not sent again.
- `Create-Job`, `Send-Document` and `Cancel-Job` were only tested against the simulator so far, `Print-Job` was tested on the real device.

## Scanning over eSCL

1. `POST /eSCL/ScanJobs` creates a job. The `Location` header contains its address.
2. `GET <job>/NextDocument` delivers the image.
3. `DELETE <job>` closes the job. **This is required:** otherwise the job stays in `Processing` and the scanner remains busy.

- A job that nobody fetches is cancelled by the printer after about five minutes.
- While the scanner is busy, creating a job is answered with 503.

| Resolution, A4 colour | Time |
|---|---|
| 300 dpi | 20 s |
| 600 dpi | 105 s |
| 1200 dpi | 171 s |

## Scan to Computer (undocumented)

1. The printer searches the network with an SLPv2 request for `NetScanMonitor-agent` to the multicast address 239.255.255.253, UDP port 2968. The PC answers with the name to show on the panel.
2. After the button press the printer sends `POST /PushScan` to TCP port 2968 of the PC. `PushScanIDIn` contains the chosen target: `01` for JPEG, `02` for PDF, `04` for preview.
3. The printer then waits for Epson's own scan software and rejects eSCL jobs with 503 for about 31 seconds. Whether its state over eSCL, IPP or port 1865 shows this waiting has not been recorded, so Me.Scan cannot tell a real button press from a forged one.

A short session on port 1865 ends this waiting time. Every packet starts with `IS`:

| Step | Packet | Payload |
|---|---|---|
| Reserve | `0x2100` | `01 a0 04 00 00 01 2c` |
| Identify | `0x2000` | `1c 58` (FS X), one byte reply |
| Finish | `0x2000` | `FIN x0000000`, 64 byte reply |
| Release | `0x2101` | none |

The port takes one connection at a time. After a connection that ended without a request it refused all others for minutes, so setup leaves it alone and its certificate is checked when it is used.

After that a scan starts within 0.3 seconds. Reserving and releasing alone is not enough. No scan command is sent here, the scan itself always runs over eSCL.

## Nozzle check (undocumented)

The pattern is printed by an ordinary print job in the format `application/vnd.epson.escpr` that contains the remote command `NC`. It uses one sheet and a little ink. The cleaning command `CH` was never tried and is not used.

## Maintenance box (unofficial)

One SNMPv1 value (`1.3.6.1.4.1.1248.1.2.2.1.1.1.4.1`, community `public`) contains Epson's `ST2` status block with the state of the maintenance box. The meaning of the values comes from an unofficial source. SNMP is unencrypted and easy to forge, so the value is only displayed.

## Sources

- The recorded behaviour of the device itself
- [epson-scan-to-mac](https://github.com/Sigma-Snaken/epson-scan-to-mac) (MIT) and [epson-scan-push](https://github.com/xJohnDoe993/epson-scan-push) for the idea behind "Scan to Computer". No code was copied.
