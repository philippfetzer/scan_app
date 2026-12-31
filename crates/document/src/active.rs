//! Takes everything out of a PDF that runs, starts or carries something. Web links and links inside the document stay.
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::HashSet;

/// Some viewers take the dictionary of a stream wherever a dictionary is expected.
fn dictionary(o: &Object) -> Option<&Dictionary> {
    match o {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    }
}

/// Text or name behind a value, wherever it is stored
fn word<'a>(doc: &'a Document, d: &'a Dictionary, key: &[u8]) -> &'a [u8] {
    match d.get(key).and_then(|v| doc.dereference(v)).map(|v| v.1) {
        Ok(Object::Name(n) | Object::String(n, _)) => n,
        _ => b"",
    }
}

/// Addresses of the web, of mail and phone, and those without a beginning such as `www.example.com`
fn is_web(address: &[u8]) -> bool {
    let address = address.trim_ascii();
    let known = [&b"http:"[..], b"https:", b"mailto:", b"tel:"];
    let start = |k: &[u8]| address.get(..k.len()).is_some_and(|a| a.eq_ignore_ascii_case(k));
    let bare = || !address.contains(&b':') && !address.starts_with(b"\\") && !address.starts_with(b"//");
    known.into_iter().any(start) || bare()
}

/// An action or note that has no place in the merged file
fn is_unwanted(doc: &Document, d: &Dictionary) -> bool {
    let action = match word(doc, d, b"S") {
        b"URI" => d.has(b"URI") && !is_web(word(doc, d, b"URI")),
        kind => matches!(
            kind,
            b"JavaScript"
                | b"Launch"
                | b"GoToR"
                | b"GoToE"
                | b"SubmitForm"
                | b"ImportData"
                | b"Rendition"
                | b"Movie"
                | b"Sound"
                | b"Thread"
                | b"GoTo3DView"
                | b"RichMediaExecute"
        ),
    };
    let note = matches!(
        word(doc, d, b"Subtype"),
        b"FileAttachment" | b"RichMedia" | b"Screen" | b"Movie" | b"Sound" | b"3D"
    );
    action || (note && d.has(b"Rect"))
}

/// Description of a file, with the file itself inside. Only the content counts: the type is often missing or misspelt,
/// and a picture may be called `EF` as well.
fn has_file(doc: &Document, d: &Dictionary) -> bool {
    let files = d.get(b"EF").and_then(|v| doc.dereference(v)).ok();
    let Some(files) = files.and_then(|v| dictionary(v.1)) else {
        return false;
    };
    let is_file = |key: &[u8]| {
        matches!(
            files.get(key).and_then(|v| doc.dereference(v)),
            Ok((_, Object::Stream(_)))
        )
    };
    [&b"F"[..], b"UF", b"DOS", b"Mac", b"Unix"].into_iter().any(is_file)
}

/// Everything unwanted that is stored on its own. References may lead over several stations.
fn search(doc: &Document) -> HashSet<ObjectId> {
    let unwanted = |o| {
        let d = doc.dereference(o).ok().and_then(|v| dictionary(v.1));
        d.is_some_and(|d| is_unwanted(doc, d))
    };
    let found = doc.objects.iter().filter(|(_, o)| unwanted(o));
    found.map(|(id, _)| *id).collect()
}

/// Returns whether something was removed.
fn clear(doc: &Document, found: &HashSet<ObjectId>, o: &mut Object) -> bool {
    let gone = |o: &Object| match o {
        Object::Reference(id) => found.contains(id),
        Object::Dictionary(d) => is_unwanted(doc, d),
        _ => false,
    };
    match o {
        Object::Array(all) => {
            let mut changed = false;
            // The place stays, other entries may count on it
            for o in all {
                if gone(o) {
                    *o = Object::Null;
                    changed = true;
                } else {
                    changed |= clear(doc, found, o);
                }
            }
            changed
        }
        Object::Dictionary(d) => clear_dictionary(doc, found, d, &gone),
        Object::Stream(s) => clear_dictionary(doc, found, &mut s.dict, &gone),
        _ => false,
    }
}

fn clear_dictionary(
    doc: &Document,
    found: &HashSet<ObjectId>,
    d: &mut Dictionary,
    gone: &impl Fn(&Object) -> bool,
) -> bool {
    let bad: Vec<Vec<u8>> = d.iter().filter(|(_, v)| gone(v)).map(|(k, _)| k.clone()).collect();
    let mut changed = !bad.is_empty();
    for key in bad {
        d.remove(&key);
    }
    if has_file(doc, d) {
        d.remove(b"EF");
        changed = true;
    }
    for (_, v) in d.iter_mut() {
        changed |= clear(doc, found, v);
    }
    changed
}

/// Dictionary behind an entry of the catalog, or the entry itself
fn entry<'a>(doc: &'a mut Document, key: &[u8]) -> Option<&'a mut Dictionary> {
    let id = doc.dereference(doc.catalog().ok()?.get(key).ok()?).ok()?.0;
    match id {
        Some(id) => match doc.objects.get_mut(&id)? {
            Object::Dictionary(d) => Some(d),
            Object::Stream(s) => Some(&mut s.dict),
            _ => None,
        },
        None => doc.catalog_mut().ok()?.get_mut(key).ok()?.as_dict_mut().ok(),
    }
}

/// Removes scripts, programs, attached files and everything nobody can reach. Returns whether there was something of
/// the first three.
pub(crate) fn remove(doc: &mut Document) -> bool {
    // What nobody can reach must not count
    doc.prune_objects();
    let mut changed = false;
    // These start by themselves or are only found through a list
    for (list, keys) in [
        (
            &b"Names"[..],
            &[&b"JavaScript"[..], b"EmbeddedFiles", b"Renditions"][..],
        ),
        (b"AcroForm", &[b"XFA"]),
    ] {
        if let Some(d) = entry(doc, list) {
            for key in keys {
                changed |= d.remove(key).is_some();
            }
        }
    }
    // Short addresses are added to this one
    let base = entry(doc, b"URI").cloned().filter(|d| d.has(b"Base"));
    if base.is_some_and(|d| !is_web(word(doc, &d, b"Base")))
        && let Some(d) = entry(doc, b"URI")
    {
        d.remove(b"Base");
        changed = true;
    }
    if let Ok(c) = doc.catalog_mut() {
        changed |= c.remove(b"Collection").is_some();
    }
    let found = search(doc);
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        let Some(slot) = doc.objects.get_mut(&id) else { continue };
        let mut o = std::mem::replace(slot, Object::Null);
        // Taken out for a moment, because deciding needs the whole document
        changed |= clear(doc, &found, &mut o);
        doc.objects.insert(id, o);
    }
    for id in &found {
        doc.objects.remove(id);
        changed = true;
    }
    doc.prune_objects();
    changed
}
