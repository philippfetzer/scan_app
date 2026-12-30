//! What may go into an installer. Only used while packing.
use std::{collections::BTreeMap, fmt::Write};

fn digest(d: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(d).iter().map(|b| format!("{b:02x}")).collect()
}

/// Lines of `runtime.txt`: platform, SHA-256, name
pub fn runtime_list(platform: &str, files: &[(String, Vec<u8>)]) -> String {
    files.iter().fold(String::new(), |mut s, (name, d)| {
        let _ = writeln!(s, "{platform} {} {name}", digest(d));
        s
    })
}

/// Every file of the runtime has to be in the list with the same content, and none may be missing.
pub fn runtime(platform: &str, files: &[(String, Vec<u8>)], list: &str) -> Result<(), String> {
    let mut expected: BTreeMap<&str, &str> = list
        .lines()
        .filter_map(|l| l.strip_prefix(platform)?.strip_prefix(' ')?.split_once(' '))
        .map(|(sum, name)| (name, sum))
        .collect();
    let mut wrong = Vec::new();
    for (name, d) in files {
        match expected.remove(name.as_str()) {
            None => wrong.push(format!("{name} is not in the list")),
            Some(sum) if sum != digest(d) => wrong.push(format!("{name} has changed")),
            Some(_) => {}
        }
    }
    wrong.extend(expected.keys().map(|n| format!("{n} is missing")));
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(wrong.join("\n"))
    }
}

/// Our own programs must not tell who built them, and must run without the Visual C++ runtime.
pub fn program(d: &[u8], user: &str, home: &str) -> Result<(), String> {
    // Texts are stored with one or two bytes per character
    let narrow: Vec<u8> = d.to_ascii_lowercase();
    let wide = |odd: usize| -> Vec<u8> { narrow.iter().skip(odd).step_by(2).copied().collect() };
    for d in [&narrow, &wide(0), &wide(1)] {
        for home in [home.to_lowercase(), home.to_lowercase().replace('\\', "/")] {
            if home.len() > 3 && find(d, home.as_bytes()).next().is_some() {
                return Err(format!("contains {home}"));
            }
        }
        // As a whole word only, it could be part of another one
        let user = user.to_lowercase();
        let letter = |at: Option<usize>| at.and_then(|n| d.get(n)).is_some_and(u8::is_ascii_alphanumeric);
        if user.len() > 3
            && find(d, user.as_bytes()).any(|n| !letter(n.checked_sub(1)) && !letter(Some(n + user.len())))
        {
            return Err(format!("contains the user name {user}"));
        }
        if find(d, b"vcruntime").next().is_some() {
            return Err("needs the Visual C++ runtime".into());
        }
    }
    Ok(())
}

fn find<'a>(d: &'a [u8], what: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    d.windows(what.len())
        .enumerate()
        .filter_map(move |(n, w)| (w == what).then_some(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listed_runtime_is_packed() {
        let files = |c: &str| vec![("a.dll".to_owned(), c.into()), (r"x\b.png".to_owned(), vec![2])];
        let list = runtime_list("x64", &files("1")) + &runtime_list("arm64", &files("2"));
        assert_eq!(runtime("x64", &files("1"), &list), Ok(()));
        assert!(runtime("x64", &files("2"), &list).unwrap_err().contains("changed"));
        assert!(runtime("x64", &files("1")[1..], &list).unwrap_err().contains("missing"));
        let mut more = files("1");
        more.push(("evil.dll".into(), vec![1]));
        assert_eq!(
            runtime("x64", &more, &list),
            Err("evil.dll is not in the list".to_owned())
        );
    }

    #[test]
    fn the_committed_list_covers_both_platforms() {
        for p in ["x64 ", "arm64 "] {
            let n = include_str!("../runtime.txt").lines().filter(|l| l.starts_with(p));
            assert!(n.count() >= 40);
        }
    }

    #[test]
    fn traces_of_the_builder_are_found() {
        let home = ["C:", "Users", "sample"].join("\\");
        let check = |text: &str| program(text.as_bytes(), "sample", &home);
        for text in [
            format!(r"..{home}\.cargo\x.rs"),
            home.replace('\\', "/").to_uppercase(),
            "by sample.".into(),
            "VCRUNTIME140.dll".into(),
        ] {
            assert!(check(&text).is_err(), "{text}");
            let wide: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert!(program(&wide, "sample", &home).is_err(), "{text}");
            assert!(program(&[&[7], &wide[..]].concat(), "sample", &home).is_err(), "{text}");
        }
        assert_eq!(check("/home/.cargo/x.rs https://example.com/samples/a"), Ok(()));
    }
}
