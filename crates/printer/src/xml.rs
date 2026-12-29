//! XML with fixed depth and size limits. Document types and custom entities are rejected.
use crate::{Error, Result};
use quick_xml::{Reader, escape::resolve_predefined_entity, events::Event};

const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 5_000;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Node {
    /// Without namespace
    pub name: String,
    pub text: String,
    pub children: Vec<Node>,
}

impl Node {
    pub fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|k| k.name == name)
    }
    /// First node with this name at any depth.
    pub fn find(&self, name: &str) -> Option<&Node> {
        self.children
            .iter()
            .find_map(|k| if k.name == name { Some(k) } else { k.find(name) })
    }
    pub fn all<'a>(&'a self, name: &str, out: &mut Vec<&'a Node>) {
        for k in &self.children {
            if k.name == name {
                out.push(k);
            }
            k.all(name, out);
        }
    }
    pub fn value(&self, name: &str) -> Option<&str> {
        self.find(name).map(|k| k.text.trim())
    }
    pub fn integer(&self, name: &str) -> Option<u32> {
        self.value(name)?.parse().ok()
    }
}

/// Returns a nameless node that contains the root element.
pub fn parse(data: &[u8]) -> Result<Node> {
    let malformed = || Error::Malformed("XML");
    let text = std::str::from_utf8(data).map_err(|_| malformed())?;
    let mut r = Reader::from_str(text.trim_start_matches(['\u{feff}', '\r', '\n', ' ', '\t']));
    let mut open = vec![Node::default()];
    let mut count = 0;
    loop {
        let e = r.read_event().map_err(|_| malformed())?;
        match &e {
            Event::Start(s) | Event::Empty(s) => {
                count += 1;
                if count > MAX_NODES || open.len() > MAX_DEPTH {
                    return Err(Error::TooLarge);
                }
                let k = Node {
                    name: AsRef::<str>::as_ref(&s.local_name()).to_owned(),
                    ..Default::default()
                };
                if let Event::Start(_) = e {
                    open.push(k);
                } else {
                    open.last_mut().ok_or_else(malformed)?.children.push(k);
                }
            }
            Event::End(_) => {
                let k = open.pop().ok_or_else(malformed)?;
                open.last_mut().ok_or_else(malformed)?.children.push(k);
            }
            Event::Text(t) => open.last_mut().ok_or_else(malformed)?.text.push_str(&t.xml10_content()),
            Event::CData(t) => open.last_mut().ok_or_else(malformed)?.text.push_str(&t.xml10_content()),
            Event::GeneralRef(x) => {
                let target = &mut open.last_mut().ok_or_else(malformed)?.text;
                match x.resolve_char_ref().map_err(|_| malformed())? {
                    Some(c) => target.push(c),
                    None => target.push_str(resolve_predefined_entity(x).ok_or_else(malformed)?),
                }
            }
            Event::DocType(_) => return Err(malformed()),
            Event::Eof => break,
            _ => {}
        }
    }
    match (open.pop(), open.is_empty()) {
        (Some(w), true) if !w.children.is_empty() => Ok(w),
        _ => Err(malformed()),
    }
}
