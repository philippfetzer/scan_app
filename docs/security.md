# Security

What Me.Scan protects, how, and where the limits are. To report a problem see [SECURITY.md](../SECURITY.md).

## Connection to the printer

- During setup the app stores the SHA-256 fingerprint of the printer's certificate. Every connection compares it **before** the first byte is sent.
- If it does not match, the connection is blocked. There is no "continue anyway". Pairing again is a deliberate step in the settings.
- Scans and prints never fall back to an unencrypted connection.
- mDNS and SNMP can be forged. mDNS only suggests addresses, and only those in the PC's own networks count. A search asks up to 16 of them at the same time, so silent devices can delay it but not easily hide the printer. SNMP only delivers values to display. Every question carries a random number, so only somebody who can read along can forge the answer.
- Me.Scan trusts the certificate that answers during setup. Pair the printer in a network you trust. The search says so if several printers or unusually many devices answer. The settings show the beginning of the fingerprint.
- "Disconnect" keeps the fingerprint of the printer. If a device with another certificate is connected later, Me.Scan shows both and asks first, whatever address and identifier the device claims. Somebody who really has a new printer sees this question once.
- While the panel button is switched on and the printer does not answer, the tray looks for it in every network the PC joins: it asks for scanners via mDNS and tries an encrypted connection to the stored address, every 20 seconds at first and every 5 minutes later. Others in that network can see that somebody is looking for a scanner, but no name, identifier or document.

## Panel button service

- Listens only on the network adapter in the printer's own network, never on an adapter that Windows reports as a VPN. Some VPN programs look like an ordinary network card. Even then the printer first has to prove itself with its certificate.
- A button press is only a hint. The scan always comes from the paired printer, after its certificate was checked.
- The printer does not prove itself when it reports a button press. Somebody who takes over its address in the network can therefore start a scan of whatever lies on the glass. The page is stored on this PC and not sent to anybody.
- At most one scan at a time and at least 10 seconds apart, 30 in a row and after that one per minute. If somebody uses this up with forged presses, the button works again a minute after they stop.
- Every scan is announced with a notification. Discarded presses are reported at most every 30 seconds and never in place of a notification about a scan.
- At most four connections at a time, each limited to 5 seconds and 64 KB. A new one ends the oldest.
- "Disconnect" also switches the panel button off. The firewall rule stays until it is deleted in the settings, because that needs administrator rights.
- Me.Scan requests inbound TCP and UDP rules for this executable, port 2968, local subnet and private profiles only. Settings checks the named rules. Rules added by Windows or older releases can differ. Check the effective Windows policy separately.

## Incoming data

- Every reply has a size limit and a total deadline. Sending a print job is limited by silence instead, because the printer takes the data only as fast as it prints. Image dimensions are checked before decoding.
- XML is read without external entities and with limited depth. Redirects are not followed.
- Everything that reads replies of the printer is fuzzed, see [`examples/fuzz.rs`](../crates/printer/examples/fuzz.rs). The same is done with PDFs and pictures, see [`examples/parsers.rs`](../crates/document/examples/parsers.rs). Drawing PDFs is up to Windows and not part of this.
- A small PDF can unpack to more than any PC holds. A second process of Me.Scan therefore reads a PDF before pages are added to it, or before it is printed with a password. Windows limits its memory to 512 MB and five times the size of the file, and it gets a minute at most. Only what it survives is read by the app itself.
- Pictures with more than 150 million pixels are refused before they are decoded.
- File reads check the opened handle and limit the bytes read. The limits are 500 MiB for printing, 128 MiB for a PDF being extended, 300 MiB per stored scan, 16 MiB per session index, 1 MiB for update state and 256 KiB for settings.

## Documents

- Editable sessions keep the unmodified JPEGs, including removed pages. Protect the session directory and any synchronised target folder accordingly. Deleting a session does not erase exported files.
- A PDF password applies only to that PDF. Automatic panel exports are unprotected. Merging creates a separate copy and keeps the selected PDF intact. PDFs with restrictions or a second password are not merged, because the copy would lose them.
- Recovery or migration of legacy masks requires explicit review before printing or exporting.
- The overview hides covers until that review is complete. A cached cover must match the first page and its current editing steps.

- Redacting overwrites the pixels of the scan before anything is calculated from them. A JPEG spreads traces of hidden text over the blocks around it, so blocks that touch a black area get the colour of the paper. In colour scans the rim is up to 8 pixels wide, and the colours around it are evened out a little further. Text recognition runs afterwards on the redacted image, so the hidden text cannot reappear. The size and place of a black area remain visible and can hint at what was there.
- Adding pages to a PDF removes scripts, actions that start programs or open files, attached files and everything that no page refers to. This also applies if they are stored in an unusual way that only some viewers accept. Ordinary web links and links inside the document stay. Me.Scan says so before.
- Exported JPEGs, and PDFs in the best quality, contain the picture as the printer sent it, but no comments, properties or other data around it.
- Password protection uses AES-256 only. Passwords are neither stored nor logged.
- Logs and notifications contain no document names, text or passwords.

## Installing and updates

- The list of files of a release is signed with an Ed25519 key that is not stored on GitHub. The app knows the public key and a spare one, and installs nothing without a valid signature, size and checksum. See [releasing](releasing.md#updates).
- An older list with a valid signature is refused as soon as the app has seen a newer one. Apps that have not seen it can be kept in the dark by whoever controls the GitHub account. That is why the settings show the day of the latest known release and whether the search still works. The first download is only as safe as the GitHub account.
- The window and the tray lock the update record while changing it. Checking and downloading require a readable record that can be saved. If the record is damaged, preserve it for diagnosis and use a verified manual installer until it is repaired. Removing the record also removes the remembered highest version.
- The installer asks for administrator rights once. It loads libraries only from the Windows folder, never from the download folder, and does not trust environment variables for any path.
- It checks its whole content before it changes anything. The previous version stays until the new one is complete, and it comes back if a step fails.
- The app is asked to close and never killed. If it is still scanning, or open for another signed-in user, nothing is installed.
- The program folder contains a list of the installed files. Updating and removing only delete these, other files in the folder stay.
- Removing deletes the program, the start menu entry, the firewall rule and the automatic start of all users who are signed in. For other users an entry without effect remains. Scans and settings stay in `%LOCALAPPDATA%\Me.Scan` until the user deletes them.

## Dependencies

- Versions are pinned in `Cargo.lock`. `cargo deny` checks known vulnerabilities, licences and sources. It runs with `tools\check.ps1` on the maintainer's PC, before every release at the latest. Nothing runs by itself.
- The files of the Windows App Runtime are compared with the checksums in `crates/setup/runtime.txt` before they go into an installer.
- `vendor/schannel` is not covered by the automatic check, because it is a local copy. It has to be checked by hand before every release.

## Limits

- Malicious software that already runs under your Windows account can read everything the app can read. It can also control the app, for example open its pages or keep it from starting, and show its own request for administrator rights.
- The installed program and the installer have no Windows certificate yet, so Windows does not name a publisher.
- The x64 version does not use the shadow stack of newer processors (CET), because that cannot be tested on the maintainer's ARM64 PC. Control Flow Guard is on.
- If your PC is stolen, only Windows device encryption protects the stored pages.
- The panel button and the nozzle check rely on undocumented behaviour and can stop working after a firmware update.

## Certificate test

The normal test suite starts an isolated Python OpenSSL server with the synthetic certificate. A local probe checks that the Windows client ignores the embedded retrieval address. The server verifies that no application byte was sent. The regular Schannel simulator used to initiate its own certificate lookup and confound that measurement.
