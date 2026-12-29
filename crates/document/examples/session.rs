//! Creates a session from image files, for trying the app without a printer:
//! `cargo run --example session -- <SESSIONS FOLDER> <NAME> <JPEG>...`
#![allow(clippy::unwrap_used)]
use document::session::Store;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [folder, name, images @ ..] = a.as_slice() else {
        return;
    };
    let mut s = Store::new(folder).unwrap().create(name).unwrap();
    for (n, i) in images.iter().enumerate() {
        s.add(n, &std::fs::read(i).unwrap(), 300).unwrap();
    }
    s.save().unwrap();
}
