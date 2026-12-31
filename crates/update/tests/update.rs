//! Updates from a server on this PC, with a key that exists only for this test.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::PathBuf,
};
use update::{Error, Installer, Manifest, Source, hex, is_newer, verify};

fn key(n: u8) -> (SigningKey, String) {
    let k = SigningKey::from_bytes(&[n; 32]);
    let public = hex(k.verifying_key().as_bytes());
    (k, public)
}

fn release(version: &str, setup: &[u8]) -> Manifest {
    let file = |p: &str| Installer {
        name: format!("MeScan-{version}-{p}-setup.exe"),
        size: setup.len() as u64,
        sha256: hex(&Sha256::digest(setup)),
    };
    Manifest {
        version: version.into(),
        released: 1_798_628_400_000,
        files: ["x64", "arm64"].map(|p| (p.to_owned(), file(p))).into(),
    }
}

fn serve(files: BTreeMap<String, Vec<u8>>) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://127.0.0.1:{}/r", server.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for mut s in server.incoming().flatten() {
            let mut lines = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok);
            let path = lines.next().unwrap_or_default();
            let path = path.split(' ').nth(1).unwrap_or_default().to_owned();
            lines.take_while(|l| !l.is_empty()).for_each(drop);
            let _ = match files.get(&path) {
                Some(d) => write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    d.len()
                )
                .and_then(|()| s.write_all(d)),
                None => write!(s, "HTTP/1.1 404 No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            };
        }
    });
    address
}

fn folder(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("mescan-update-{}-{name}", std::process::id()))
}

fn server(m: &Manifest, signer: &SigningKey, setup: &[u8]) -> String {
    let json = serde_json::to_vec(m).unwrap();
    let signature = hex(&signer.sign(&json).to_bytes());
    let mut files = BTreeMap::from([
        ("/r/latest/download/update.json".to_owned(), json),
        ("/r/latest/download/update.json.sig".to_owned(), signature.into_bytes()),
    ]);
    for f in m.files.values() {
        files.insert(format!("/r/download/v{}/{}", m.version, f.name), setup.to_vec());
    }
    serve(files)
}

/// The latest release if it is newer than `current`
fn check(source: &Source, current: &str) -> Result<Option<Manifest>, Error> {
    Ok(Some(source.latest()?).filter(|m| is_newer(&m.version, current)))
}

#[test]
fn a_new_release_is_found_and_downloaded() {
    let (signer, public) = key(7);
    let setup = vec![42; 300_000];
    let source = Source::new(&server(&release("1.2.0", &setup), &signer, &setup), &[&public]);
    assert_eq!(check(&source, "1.2.0"), Ok(None));
    assert_eq!(check(&source, "1.10.0"), Ok(None), "an older release is never offered");
    let found = check(&source, "1.1.9").unwrap().unwrap();
    let folder = folder("good");
    let ready = source.download(&found, &folder).unwrap();
    assert_eq!(std::fs::read(&ready.path).unwrap(), setup);
    assert!(std::fs::write(&ready.path, b"other").is_err(), "locked until it starts");
    assert!(std::fs::remove_file(&ready.path).is_err());
    drop(ready);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_link_that_is_turned_does_not_lead_to_another_file() {
    let (signer, public) = key(7);
    let setup = vec![42; 5000];
    let source = Source::new(&server(&release("1.2.0", &setup), &signer, &setup), &[&public]);
    let base = folder("link");
    let (real, other, link) = (base.join("real"), base.join("other"), base.join("link"));
    let turn = |to: &PathBuf| {
        let _ = std::fs::remove_dir(&link);
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, to])
            .output();
        assert!(made.unwrap().status.success());
    };
    for f in [&real, &other] {
        std::fs::create_dir_all(f.join("update")).unwrap();
    }
    turn(&real);
    let found = check(&source, "1.0.0").unwrap().unwrap();
    let ready = source.download(&found, &link.join("update")).unwrap();
    let name = ready.path.file_name().unwrap();
    std::fs::write(other.join("update").join(name), b"evil").unwrap();
    turn(&other);
    assert_eq!(std::fs::read(link.join("update").join(name)).unwrap(), b"evil");
    assert_eq!(std::fs::read(&ready.path).unwrap(), setup);
    assert!(std::fs::rename(&real, base.join("away")).is_err());
    drop(ready);
    std::fs::remove_dir(&link).unwrap();
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn wrong_signatures_and_changed_files_are_refused() {
    let ((signer, public), (_, other)) = (key(7), key(8));
    let setup = vec![1; 5000];
    let m = release("2.0.0", &setup);
    assert_eq!(
        check(&Source::new(&server(&m, &signer, &setup), &[&other]), "1.0.0"),
        Err(Error::Untrusted)
    );
    for changed in [vec![2; 5000], vec![1; 4999], vec![1; 5001]] {
        let source = Source::new(&server(&m, &signer, &changed), &[&other, &public]);
        let found = check(&source, "1.0.0").unwrap().unwrap();
        let folder = folder(&format!("bad-{}-{}", changed.len(), changed[0]));
        assert_eq!(source.download(&found, &folder).err(), Some(Error::Untrusted));
        assert!(!folder.exists());
    }
}

#[test]
fn a_signed_list_cannot_name_other_places() {
    let (signer, public) = key(7);
    for (version, name) in [
        ("1.0.0", "..\\a.exe"),
        ("1.0.0", "a/b.exe"),
        ("1.0.0", "a.bat"),
        ("1.0", "a.exe"),
    ] {
        let mut m = release(version, b"x");
        m.files.get_mut("x64").unwrap().name = name.into();
        let json = serde_json::to_vec(&m).unwrap();
        let signature = hex(&signer.sign(&json).to_bytes());
        assert_eq!(
            verify(&json, &signature, &[&public]),
            Err(Error::Untrusted),
            "{version} {name}"
        );
    }
    assert_eq!(verify(b"{}", "", &[&public]), Err(Error::Untrusted));
}

#[test]
fn no_release_and_no_network() {
    let (_, public) = key(7);
    assert_eq!(
        check(&Source::new(&serve(BTreeMap::new()), &[&public]), "1.0.0"),
        Err(Error::Offline)
    );
    assert_eq!(
        check(&Source::new("http://127.0.0.1:9/r", &[&public]), "1.0.0"),
        Err(Error::Offline)
    );
    assert_eq!(
        check(&Source::new("http://example.com/r", &[&public]), "1.0.0"),
        Err(Error::Offline)
    );
}

/// The list of 1.0.0 as it was published. Later lists need the same form, because the apps out there read them.
#[test]
fn the_first_release_is_accepted_with_the_real_key() {
    let json = r#"{
 "version": "1.0.0",
 "files": {
  "x64": {
   "name": "MeScan-1.0.0-x64-setup.exe",
   "size": 15032320,
   "sha256": "d85962d59856f04f56e885bef8db617e7407da0ef666d3268c3bb53f4155cf10"
  },
  "arm64": {
   "name": "MeScan-1.0.0-arm64-setup.exe",
   "size": 15534080,
   "sha256": "373215319ea9df0f3b10830ff2eacc9e9e8fec9f73f51e84cd1ad7da1124f13f"
  }
 }
}"#;
    let signature = concat!(
        "f2291ec4a78c5ac1fab40db86b0857552c65c71d866a9a8f181e7987e6f223b8",
        "88e6e38aee8ecc8fe6a9633e05d0e0cc9c1f24be20a93f97f34c41dab4973a00"
    );
    let m = verify(json.as_bytes(), signature, &update::KEYS).unwrap();
    assert!(m.version == "1.0.0" && m.files.len() == 2);
    let changed = json.replace("1.0.0", "1.0.1");
    assert_eq!(
        verify(changed.as_bytes(), signature, &update::KEYS),
        Err(Error::Untrusted)
    );
}

#[test]
fn versions_are_compared_as_numbers() {
    assert!(is_newer("1.10.0", "1.9.9"));
    assert!(is_newer("2.0.0", "1.99.99"));
    for (a, b) in [
        ("1.0.0", "1.0.0"),
        ("1.0.0", "1.0.1"),
        ("1.1.0-beta", "1.0.0"),
        ("", "1.0.0"),
        ("+1.1.0", "1.0.0"),
    ] {
        assert!(!is_newer(a, b), "{a} {b}");
    }
}
