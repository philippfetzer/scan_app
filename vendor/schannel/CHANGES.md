# schannel 0.1.31 with one change

Source: crates.io, licence MIT (`LICENSE.md`). The only functional change is in `validate` in `src/tls_stream.rs`: while building the certificate chain, Windows may no longer fetch anything from the network.

**Why:** The chain is built before the app gets to compare the fingerprint. An unknown device could name an address in its certificate and Windows would contact it. If that address did not answer, the connection hung for 15 seconds and ignored both the deadline and cancelling. The tests `vendored_tls_still_forbids_fetching` and `certificate_fetches_nothing` guard this.

**Consequence:** This copy is only suitable for talking to the printer, not for connections to the internet, because it does not fetch missing intermediate certificates.

**Maintenance:** `cargo deny` reports no advisories for this copy. Check https://rustsec.org for `schannel` before every release. The file `src/test.rs` was removed and two compiler lints were silenced in `src/lib.rs`.
