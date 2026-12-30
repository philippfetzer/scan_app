//! Signs releases. The private keys are encrypted by Windows for the current user.
//!
//! `key create <key file>` creates a key and prints the public part.
//! `key sign <key file> <update.json>` writes `update.json.sig` next to the list, after checking the installers beside it.
//! `key backup <key file> <backup file>` writes a copy that opens on any PC, but only with its passphrase.
//! `key restore <backup file> <key file>` turns such a copy into a key file for the current user.
//!
//! A backup is a text file: PBKDF2-HMAC-SHA512 turns the passphrase and `salt` into the key for AES-256-GCM. `sealed`
//! is the encrypted Ed25519 seed followed by the tag, all lines above it are authenticated as well.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::{
    io::Write,
    path::Path,
    ptr::{null, null_mut},
};
use update::{hex, unhex};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::*,
    System::Console::{ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode},
};

const ITERATIONS: u64 = 1_000_000;
const TITLE: &str = "mescan-key-backup 1";

type Seed = [u8; 32];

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
                null_mut(),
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

fn random<const N: usize>() -> [u8; N] {
    let mut d = [0; N];
    // SAFETY: the length belongs to the buffer.
    let r = unsafe { BCryptGenRandom(null_mut(), d.as_mut_ptr(), N as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    assert_eq!(r, 0);
    d
}

fn public(seed: &Seed) -> String {
    hex(SigningKey::from_bytes(seed).verifying_key().as_bytes())
}

/// Never replaces a file, it could be the only copy of a key.
fn write_new(file: &Path, d: &[u8]) {
    let mut f = std::fs::File::create_new(file).expect("the file must not exist yet");
    f.write_all(d).unwrap();
    f.sync_all().unwrap();
}

fn load(file: &Path) -> Seed {
    protect(&std::fs::read(file).unwrap(), false).try_into().unwrap()
}

/// AES-256-GCM. `None` if the tag does not match.
fn aes(on: bool, key: &Seed, mut nonce: [u8; 12], head: &str, data: &Seed, tag: &mut [u8; 16]) -> Option<Seed> {
    let (mut k, mut out, mut n) = (null_mut(), [0; 32], 0);
    let info = BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO {
        cbSize: size_of::<BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO>() as u32,
        dwInfoVersion: BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO_VERSION,
        pbNonce: nonce.as_mut_ptr(),
        cbNonce: 12,
        pbAuthData: head.as_ptr().cast_mut(),
        cbAuthData: head.len() as u32,
        pbTag: tag.as_mut_ptr(),
        cbTag: 16,
        ..Default::default()
    };
    let call = if on { BCryptEncrypt } else { BCryptDecrypt };
    // SAFETY: all lengths belong to their buffers, the key is destroyed once.
    unsafe {
        let r = BCryptGenerateSymmetricKey(BCRYPT_AES_GCM_ALG_HANDLE, &mut k, null_mut(), 0, key.as_ptr(), 32, 0);
        assert_eq!(r, 0);
        let info = (&raw const info).cast();
        let r = call(
            k,
            data.as_ptr(),
            32,
            info,
            null_mut(),
            0,
            out.as_mut_ptr(),
            32,
            &mut n,
            0,
        );
        BCryptDestroyKey(k);
        (r == 0 && n == 32).then_some(out)
    }
}

fn derive(passphrase: &str, salt: &Seed, iterations: u64) -> Seed {
    let mut key = [0; 32];
    // SAFETY: all lengths belong to their buffers.
    let r = unsafe {
        BCryptDeriveKeyPBKDF2(
            BCRYPT_HMAC_SHA512_ALG_HANDLE,
            passphrase.as_ptr(),
            passphrase.len() as u32,
            salt.as_ptr(),
            32,
            iterations,
            key.as_mut_ptr(),
            32,
            0,
        )
    };
    assert_eq!(r, 0);
    key
}

fn seal(seed: &Seed, passphrase: &str, iterations: u64) -> String {
    let (salt, nonce, mut tag) = (random(), random(), [0; 16]);
    let head = format!(
        "{TITLE}\npublic {}\npbkdf2-hmac-sha512 {iterations}\nsalt {}\naes-256-gcm {}\n",
        public(seed),
        hex(&salt),
        hex(&nonce)
    );
    let key = derive(passphrase, &salt, iterations);
    let data = aes(true, &key, nonce, &head, seed, &mut tag).unwrap();
    format!("{head}sealed {}{}\n", hex(&data), hex(&tag))
}

fn open(backup: &str, passphrase: &str) -> Result<Seed, &'static str> {
    let backup = backup.replace("\r\n", "\n");
    let (head, sealed) = backup.split_once("sealed ").ok_or("not a backup")?;
    let value = |name: &str| head.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(' '));
    let parts = || {
        let iterations: u64 = value("pbkdf2-hmac-sha512")?.parse().ok()?;
        let sealed: [u8; 48] = unhex(sealed)?;
        let (data, tag) = sealed.split_first_chunk::<32>()?;
        let known = head.lines().next() == Some(TITLE) && (1..=100_000_000).contains(&iterations);
        known.then_some((
            iterations,
            unhex(value("salt")?)?,
            unhex(value("aes-256-gcm")?)?,
            *data,
            <[u8; 16]>::try_from(tag).ok()?,
        ))
    };
    let (iterations, salt, nonce, data, mut tag) = parts().ok_or("not a backup")?;
    let key = derive(passphrase, &salt, iterations);
    aes(false, &key, nonce, head, &data, &mut tag)
        .filter(|seed| value("public") == Some(public(seed).as_str()))
        .ok_or("the passphrase is wrong or the file was changed")
}

fn create(file: &Path) -> String {
    let seed = random();
    write_new(file, &protect(&seed, true));
    public(&seed)
}

fn backup(file: &Path, target: &Path, passphrase: &str, iterations: u64) -> String {
    let seed = load(file);
    write_new(target, seal(&seed, passphrase, iterations).as_bytes());
    // Only what can be opened again is a backup
    let again = open(&std::fs::read_to_string(target).unwrap(), passphrase).unwrap();
    assert!(again == seed);
    public(&seed)
}

fn restore(file: &Path, target: &Path, passphrase: &str) -> Result<String, &'static str> {
    let seed = open(&std::fs::read_to_string(file).unwrap(), passphrase)?;
    write_new(target, &protect(&seed, true));
    Ok(public(&seed))
}

/// Reads a line without showing it. Never from a pipe or an argument, where it would stay readable.
fn ask(question: &str) -> String {
    let (mut mode, mut line) = (0, String::new());
    // SAFETY: the result outlives the call.
    let input = unsafe {
        let h = GetStdHandle(STD_INPUT_HANDLE);
        assert!(GetConsoleMode(h, &mut mode) != 0, "start this in a console window");
        h
    };
    print!("{question}: ");
    std::io::stdout().flush().unwrap();
    // SAFETY: the handle belongs to this process as long as it runs.
    unsafe { SetConsoleMode(input, mode & !ENABLE_ECHO_INPUT) };
    let r = std::io::stdin().read_line(&mut line);
    // SAFETY: as above.
    unsafe { SetConsoleMode(input, mode) };
    println!();
    r.unwrap();
    line.trim_end_matches(['\r', '\n']).to_owned()
}

/// Latest release according to the tags of the repository
fn last_release() -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["tag", "--list", "v*"])
        .output()
        .ok()?;
    let tags = String::from_utf8(out.stdout).ok()?;
    let versions = tags.lines().filter_map(|t| t.strip_prefix('v'));
    versions
        .fold(None, |best: Option<&str>, v| {
            best.filter(|b| !update::is_newer(v, b)).or(Some(v))
        })
        .map(str::to_owned)
}

fn sign(file: &Path, list: &str) {
    let json = std::fs::read(list).unwrap();
    let signature = hex(&SigningKey::from_bytes(&load(file)).sign(&json).to_bytes());
    let m = update::verify(&json, &signature, &update::KEYS).expect("the app does not know this key");
    assert_eq!(m.files.len(), 2);
    let last = last_release().expect("git does not show the last release, start this in the repository");
    assert!(
        update::is_newer(&m.version, &last),
        "{} is not newer than {last}",
        m.version
    );
    assert!(m.released > 0, "the day of the release is missing");
    for f in m.files.values() {
        let d = std::fs::read(Path::new(list).with_file_name(&f.name)).unwrap();
        assert!(
            d.len() as u64 == f.size && hex(&Sha256::digest(&d)) == f.sha256,
            "{}",
            f.name
        );
    }
    std::fs::write(format!("{list}.sig"), signature).unwrap();
    println!("signed {}, the release after {last}", m.version);
    for f in m.files.values() {
        println!("{}  {}", f.sha256, f.name);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["create", file] => println!("{}", create(Path::new(file))),
        ["sign", file, list] => sign(Path::new(file), list),
        ["backup", file, target] => {
            let passphrase = ask("New passphrase, at least 16 characters");
            assert!(passphrase.chars().count() >= 16, "the passphrase is too short");
            assert!(passphrase == ask("Again"), "the two passphrases differ");
            let public = backup(Path::new(file), Path::new(target), &passphrase, ITERATIONS);
            println!("backup of {public}");
        }
        ["restore", file, target] => match restore(Path::new(file), Path::new(target), &ask("Passphrase")) {
            Ok(k) if update::KEYS.contains(&k.as_str()) => println!("restored {k}"),
            Ok(k) => println!("restored {k}, but the app does not know this key"),
            Err(e) => panic!("{e}"),
        },
        _ => println!(
            "key create <key file> | key sign <key file> <update.json> | \
             key backup <key file> <backup file> | key restore <backup file> <key file>"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_opens_only_with_its_passphrase() {
        let folder = std::env::temp_dir().join(format!("mescan-key-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let [key, copy, again] = ["a.key", "a.txt", "b.key"].map(|n| folder.join(n));
        let public = create(&key);
        assert_eq!(backup(&key, &copy, "a long passphrase", 1000), public);
        assert!(restore(&copy, &again, "a long passphrasE").is_err() && !again.exists());
        assert_eq!(restore(&copy, &again, "a long passphrase"), Ok(public));
        assert!(load(&key) == load(&again));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_changed_backup_is_refused() {
        let good = seal(&[7; 32], "passphrase", 1000);
        assert_eq!(open(&good.replace('\n', "\r\n"), "passphrase"), Ok([7; 32]));
        for (n, line) in good.lines().enumerate() {
            let last = line.chars().last().unwrap();
            let other = if last == '1' { '2' } else { '1' };
            let changed = format!("{}{other}", &line[..line.len() - 1]);
            if n > 0 {
                assert!(open(&good.replace(line, &changed), "passphrase").is_err(), "{line}");
            }
        }
        assert!(open("", "passphrase").is_err());
    }

    /// Computed with Python: the format must stay readable without this program.
    #[test]
    fn the_key_derivation_is_the_standard_one() {
        assert_eq!(hex(&derive("passphrase", &[1; 32], 1000)), EXPECTED);
    }
    const EXPECTED: &str = "3066795ac58c5d9068e0635f29953b2fad09c6f833a6e35b94269e4d0b35d556";
}
