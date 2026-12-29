//! Signs releases. The private keys are encrypted by Windows for the current user and never leave this PC.
//!
//! `key create <file>` creates a key and prints the public part.
//! `key sign <file> <update.json>` writes `update.json.sig` next to the list, after checking the installers beside it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::{path::Path, ptr::null};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};

fn protect(data: &[u8], on: bool) -> Vec<u8> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: the input is only read, the output is copied and freed once.
    unsafe {
        let ok = if on {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        assert!(ok != 0, "Windows cannot open this key with the current account");
        let d = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        d
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["create", file] => {
            let mut seed = [0u8; 32];
            // SAFETY: the length belongs to the buffer.
            let r = unsafe {
                BCryptGenRandom(
                    std::ptr::null_mut(),
                    seed.as_mut_ptr(),
                    32,
                    BCRYPT_USE_SYSTEM_PREFERRED_RNG,
                )
            };
            assert_eq!(r, 0);
            let mut f = std::fs::File::create_new(file).expect("the file must not exist yet");
            std::io::Write::write_all(&mut f, &protect(&seed, true)).unwrap();
            println!(
                "{}",
                update::hex(SigningKey::from_bytes(&seed).verifying_key().as_bytes())
            );
        }
        ["sign", file, list] => {
            let seed: [u8; 32] = protect(&std::fs::read(file).unwrap(), false).try_into().unwrap();
            let json = std::fs::read(list).unwrap();
            let signature = update::hex(&SigningKey::from_bytes(&seed).sign(&json).to_bytes());
            let m = update::verify(&json, &signature, &update::KEYS).expect("the app does not know this key");
            assert_eq!(m.files.len(), 2);
            for f in m.files.values() {
                let d = std::fs::read(Path::new(list).with_file_name(&f.name)).unwrap();
                assert!(
                    d.len() as u64 == f.size && update::hex(&Sha256::digest(&d)) == f.sha256,
                    "{}",
                    f.name
                );
            }
            std::fs::write(format!("{list}.sig"), signature).unwrap();
            println!("signed {}", m.version);
        }
        _ => println!("key create <file> | key sign <file> <update.json>"),
    }
}
