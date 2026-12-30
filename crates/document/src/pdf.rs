//! Creates PDFs and appends pages to existing ones.
//!
//! The recognised text is written invisibly over the page image. It uses an embedded font whose characters are all
//! empty, so every script works without shipping real fonts.
use crate::{Error, Result, active, guard, recognition::Word};
use lopdf::{
    Dictionary, Document, EncryptionState, EncryptionVersion, LoadOptions, Object, ObjectId, Permissions, Stream,
    StringFormat, dictionary,
    encryption::crypt_filters::{Aes256CryptFilter, CryptFilter},
};
use std::{collections::BTreeMap, fmt::Write as _, sync::Arc};

const FONT: &[u8] = include_bytes!("../assets/blank.ttf");
const SRGB: &[u8] = include_bytes!("../assets/srgb.icc");

pub enum Picture {
    Jpeg {
        data: Vec<u8>,
        grey: bool,
    },
    /// One bit per pixel, rows filled up to whole bytes, 1 is white
    Bits(Vec<u8>),
}

pub struct PdfPage {
    pub picture: Picture,
    pub width: u32,
    pub height: u32,
    /// Size on paper in points (1/72 inch)
    pub size: (f32, f32),
    pub words: Vec<Word>,
}

pub struct Meta<'a> {
    pub title: &'a str,
    /// Milliseconds since 1970 in UTC
    pub time: i64,
    /// Difference between local time and UTC in minutes
    pub offset: i32,
    pub archive: bool,
    pub password: Option<&'a str>,
}

/// What matters before appending to an existing PDF
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traits {
    pub pages: usize,
    pub signed: bool,
    pub form: bool,
    pub archive: bool,
    pub protected: bool,
    /// Contains scripts, programs or attached files, which are not taken over
    pub active: bool,
}

/// Year, month, day of a day count since 1970
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let d = z.rem_euclid(146_097);
    let y = (d - d / 1460 + d / 36_524 - d / 146_096) / 365;
    let n = d - (365 * y + y / 4 - y / 100);
    let m = (5 * n + 2) / 153;
    let month = if m < 10 { m + 3 } else { m - 9 };
    (y + era * 400 + i64::from(month <= 2), month, n - (153 * m + 2) / 5 + 1)
}

/// Local date and time as numbers: year, month, day, hour, minute, second
pub fn local_time(time: i64, offset: i32) -> [i64; 6] {
    let s = time.div_euclid(1000) + i64::from(offset) * 60;
    let (y, m, d) = civil(s.div_euclid(86_400));
    let r = s.rem_euclid(86_400);
    [y, m, d, r / 3600, r / 60 % 60, r % 60]
}

fn dates(m: &Meta) -> (String, String) {
    let [y, mo, d, h, mi, s] = local_time(m.time, m.offset);
    let sign = if m.offset < 0 { '-' } else { '+' };
    let (oh, om) = (m.offset.abs() / 60, m.offset.abs() % 60);
    (
        format!("D:{y:04}{mo:02}{d:02}{h:02}{mi:02}{s:02}{sign}{oh:02}'{om:02}'"),
        format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}{sign}{oh:02}:{om:02}"),
    )
}

fn text_string(t: &str) -> Object {
    let mut b = vec![0xfe, 0xff];
    b.extend(t.encode_utf16().flat_map(u16::to_be_bytes));
    Object::String(b, StringFormat::Hexadecimal)
}

fn packed(dict: Dictionary, data: Vec<u8>) -> Stream {
    let mut s = Stream::new(dict, data);
    let _ = s.compress();
    s
}

/// Says that every character code is its own UTF-16 unit. Within a range only the last byte may change, and a block holds
/// at most 100 ranges.
fn unicode_map() -> String {
    let mut map = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n/CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    for block in (0..=255u8).collect::<Vec<_>>().chunks(100) {
        let _ = writeln!(map, "{} beginbfrange", block.len());
        for high in block {
            let _ = writeln!(map, "<{high:02X}00> <{high:02X}FF> <{high:02X}00>");
        }
        map.push_str("endbfrange\n");
    }
    map.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    map
}

fn font(doc: &mut Document) -> ObjectId {
    let file = doc.add_object(packed(dictionary! { "Length1" => FONT.len() as i64 }, FONT.to_vec()));
    let descriptor = doc.add_object(dictionary! {
        "Type" => "FontDescriptor", "FontName" => "MeScanBlank", "Flags" => 4,
        "FontBBox" => vec![0.into(), 0.into(), 500.into(), 1000.into()],
        "ItalicAngle" => 0, "Ascent" => 1000, "Descent" => 0, "CapHeight" => 1000, "StemV" => 80,
        "FontFile2" => file,
    });
    // Every character uses the same empty glyph
    let glyphs = doc.add_object(packed(Dictionary::new(), [0u8, 1].repeat(65_536)));
    let child = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "CIDFontType2", "BaseFont" => "MeScanBlank",
        "CIDSystemInfo" => dictionary! {
            "Registry" => Object::string_literal("Adobe"), "Ordering" => Object::string_literal("Identity"), "Supplement" => 0,
        },
        "FontDescriptor" => descriptor, "DW" => 500, "CIDToGIDMap" => glyphs,
    });
    let unicode = doc.add_object(packed(Dictionary::new(), unicode_map().into_bytes()));
    doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "MeScanBlank", "Encoding" => "Identity-H",
        "DescendantFonts" => vec![child.into()], "ToUnicode" => unicode,
    })
}

/// Chinese and Japanese are written without spaces
fn is_dense(c: char) -> bool {
    matches!(c, '\u{3000}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}')
}

fn content(p: &PdfPage) -> String {
    let (w, h) = p.size;
    let mut c = format!("q {w:.3} 0 0 {h:.3} 0 0 cm /Im Do Q\n");
    if p.words.is_empty() {
        return c;
    }
    let k = w / p.width.max(1) as f32;
    c.push_str("BT 3 Tr\n");
    for (i, word) in p.words.iter().enumerate() {
        let size = (word.height * k).max(1.0);
        let units = word.text.encode_utf16().count() as f32;
        let stretch = (word.width * k / (units * 0.5 * size) * 100.0).clamp(1.0, 10_000.0);
        let mut hex: String = word.text.encode_utf16().fold(String::new(), |mut s, u| {
            let _ = write!(s, "{u:04X}");
            s
        });
        let next = p.words.get(i + 1).and_then(|n| n.text.chars().next());
        let dense = word.text.chars().next_back().is_some_and(is_dense) && next.is_some_and(is_dense);
        if !word.ends_line && !dense {
            hex.push_str("0020");
        }
        let _ = writeln!(
            c,
            "/F {size:.2} Tf {stretch:.1} Tz 1 0 0 1 {:.2} {:.2} Tm <{hex}> Tj",
            word.x * k,
            h - (word.y + word.height) * k
        );
    }
    c.push_str("ET\n");
    c
}

fn add_pages(doc: &mut Document, parent: ObjectId, pages: Vec<PdfPage>) -> Vec<ObjectId> {
    let font = pages.iter().any(|p| !p.words.is_empty()).then(|| font(doc));
    pages
        .into_iter()
        .map(|p| {
            let text = content(&p);
            let mut d = dictionary! {
                "Type" => "XObject", "Subtype" => "Image",
                "Width" => i64::from(p.width), "Height" => i64::from(p.height),
            };
            let picture = match p.picture {
                Picture::Jpeg { data, grey } => {
                    d.set("ColorSpace", if grey { "DeviceGray" } else { "DeviceRGB" });
                    d.set("BitsPerComponent", 8);
                    d.set("Filter", "DCTDecode");
                    Stream::new(d, data).with_compression(false)
                }
                Picture::Bits(data) => {
                    d.set("ColorSpace", "DeviceGray");
                    d.set("BitsPerComponent", 1);
                    packed(d, data)
                }
            };
            let picture = doc.add_object(picture);
            let content = doc.add_object(packed(Dictionary::new(), text.into_bytes()));
            let mut resources = dictionary! { "XObject" => dictionary! { "Im" => picture } };
            if let Some(f) = font {
                resources.set("Font", dictionary! { "F" => f });
            }
            doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => parent, "Rotate" => 0,
                "MediaBox" => vec![0.into(), 0.into(), p.size.0.into(), p.size.1.into()],
                "CropBox" => vec![0.into(), 0.into(), p.size.0.into(), p.size.1.into()],
                "Resources" => resources, "Contents" => content,
            })
        })
        .collect()
}

fn escape(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0u8; N];
    // SAFETY: the buffer is valid for N bytes. The flag selects the random generator of Windows.
    let r = unsafe {
        windows_sys::Win32::Security::Cryptography::BCryptGenRandom(
            std::ptr::null_mut(),
            b.as_mut_ptr(),
            N as u32,
            windows_sys::Win32::Security::Cryptography::BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if r == 0 {
        Ok(b)
    } else {
        Err(Error::System("random numbers".into()))
    }
}

fn identify(doc: &mut Document) -> Result<()> {
    let id = Object::String(random::<16>()?.to_vec(), StringFormat::Hexadecimal);
    doc.trailer.set("ID", vec![id.clone(), id]);
    Ok(())
}

/// AES-256. The same password opens the file and allows changes.
fn protect(doc: &mut Document, password: &str) -> Result<()> {
    if !doc.trailer.has(b"ID") {
        identify(doc)?;
    }
    let key = random::<32>()?;
    let filter: Arc<dyn CryptFilter> = Arc::new(Aes256CryptFilter);
    let state = EncryptionState::try_from(EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters: BTreeMap::from([(b"StdCF".to_vec(), filter)]),
        file_encryption_key: &key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: password,
        user_password: password,
        permissions: Permissions::all(),
    })?;
    Ok(doc.encrypt(&state)?)
}

fn finish(mut doc: Document, password: Option<&str>, pages: usize) -> Result<Vec<u8>> {
    if let Some(p) = password {
        protect(&mut doc, p)?;
    }
    let mut out = Vec::new();
    doc.save_to(&mut out)?;
    drop(doc);
    // Nothing leaves this function unread: whoever gets the file can rely on it opening
    let check = load(&out, password)?;
    if check.get_pages().len() != pages {
        return Err(Error::PdfDamaged);
    }
    Ok(out)
}

pub fn create(pages: Vec<PdfPage>, meta: &Meta) -> Result<Vec<u8>> {
    if meta.archive && meta.password.is_some() {
        return Err(Error::PasswordWithArchive);
    }
    let count = pages.len();
    let mut doc = Document::with_version("1.7");
    let root = doc.new_object_id();
    let ids = add_pages(&mut doc, root, pages);
    doc.objects.insert(
        root,
        dictionary! {
            "Type" => "Pages", "Count" => count as i64,
            "Kids" => ids.into_iter().map(Object::from).collect::<Vec<_>>(),
        }
        .into(),
    );
    let mut catalog = dictionary! { "Type" => "Catalog", "Pages" => root };
    let (date, iso) = dates(meta);
    if meta.archive {
        let profile = doc.add_object(packed(dictionary! { "N" => 3 }, SRGB.to_vec()));
        catalog.set(
            "OutputIntents",
            vec![Object::Dictionary(dictionary! {
                "Type" => "OutputIntent", "S" => "GTS_PDFA1",
                "OutputConditionIdentifier" => Object::string_literal("sRGB"), "DestOutputProfile" => profile,
            })],
        );
        let xmp = format!(
            "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\" xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\"><pdfaid:part>2</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance><dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:title><xmp:CreateDate>{iso}</xmp:CreateDate><xmp:ModifyDate>{iso}</xmp:ModifyDate><pdf:Producer>Me.Scan</pdf:Producer></rdf:Description></rdf:RDF></x:xmpmeta>\n<?xpacket end=\"w\"?>",
            escape(meta.title)
        );
        let metadata = doc.add_object(
            Stream::new(
                dictionary! { "Type" => "Metadata", "Subtype" => "XML" },
                xmp.into_bytes(),
            )
            .with_compression(false),
        );
        catalog.set("Metadata", metadata);
    }
    let catalog = doc.add_object(catalog);
    let info = doc.add_object(dictionary! {
        "Title" => text_string(meta.title), "Producer" => Object::string_literal("Me.Scan"),
        "CreationDate" => Object::string_literal(date.as_str()), "ModDate" => Object::string_literal(date.as_str()),
    });
    doc.trailer.set("Root", catalog);
    doc.trailer.set("Info", info);
    identify(&mut doc)?;
    finish(doc, meta.password, count)
}

/// Far more than any real list of objects needs. Pictures do not count, they stay packed.
const MAX_UNPACKED: usize = 32 << 20;

/// Reads a PDF from an unknown source. A panic inside the library only means that the file is damaged. Running out of
/// memory would end the program, see [`guard`].
fn read(data: &[u8], password: Option<&str>) -> Result<Document> {
    let options = LoadOptions {
        password: password.map(str::to_owned),
        max_decompressed_size: Some(MAX_UNPACKED),
        ..LoadOptions::default()
    };
    Ok(
        std::panic::catch_unwind(|| Document::load_mem_with_options(data, options))
            .map_err(|_| Error::PdfDamaged)??,
    )
}

pub(crate) fn load(data: &[u8], password: Option<&str>) -> Result<Document> {
    let doc = read(data, password)?;
    if doc.is_encrypted() {
        return Err(Error::PasswordNeeded);
    }
    Ok(doc)
}

/// Everything that [`open`] reads, for [`guard::serve`]
pub(crate) fn rehearse(data: &[u8], password: Option<&str>) {
    let _ = read(data, password);
    if password.is_some() {
        let _ = read(data, None);
    }
}

fn traits(doc: &Document) -> Traits {
    let catalog = doc.catalog().ok();
    let form = catalog.and_then(|c| doc.get_dict_in_dict(c, b"AcroForm").ok());
    let fields = form
        .and_then(|f| f.get(b"Fields").ok())
        .and_then(|f| doc.dereference(f).ok())
        .and_then(|(_, f)| f.as_array().ok())
        .is_some_and(|f| !f.is_empty());
    let metadata = catalog
        .and_then(|c| c.get(b"Metadata").ok())
        .and_then(|m| doc.dereference(m).ok())
        .and_then(|(_, m)| m.as_stream().ok())
        .map(|m| {
            // Real metadata is small, but a few bytes can unpack to gigabytes
            m.decompressed_content_with_limit(1 << 20)
                .unwrap_or_else(|_| m.content.clone())
        });
    Traits {
        pages: doc.get_pages().len(),
        signed: doc
            .objects
            .values()
            .any(|o| matches!(o, Object::Dictionary(d) if d.has(b"ByteRange"))),
        form: fields,
        archive: metadata.is_some_and(|m| m.windows(6).any(|w| w == b"pdfaid")),
        protected: doc.was_encrypted(),
        active: false,
    }
}

/// Opens a PDF that is about to get more pages. The new file has one password for everything. If the old one has
/// restrictions or a second password that is not known here, it would lose protection and is refused.
fn open(data: &[u8], password: Option<&str>) -> Result<Document> {
    guard::probe(data, password)?;
    let doc = load(data, password)?;
    let Some(state) = &doc.encryption_state else {
        return Ok(doc);
    };
    // Without a password the entries that check it stay in place
    let locked = read(data, None)?;
    let only = |p: &str| locked.authenticate_user_password(p).is_ok() && locked.authenticate_owner_password(p).is_ok();
    if state.permissions().contains(Permissions::all()) && password.is_some_and(only) {
        Ok(doc)
    } else {
        Err(Error::Restricted)
    }
}

/// Looks at a PDF before pages are added to it
pub fn inspect(data: &[u8], password: Option<&str>) -> Result<Traits> {
    let mut doc = open(data, password)?;
    let before = traits(&doc);
    if before.pages == 0 {
        return Err(Error::PdfDamaged);
    }
    Ok(Traits {
        active: active::remove(&mut doc),
        ..before
    })
}

/// The same document without encryption, for programs that cannot open it otherwise. Never written to disk.
pub(crate) fn unprotected(data: &[u8], password: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    load(data, Some(password))?.save_to(&mut out)?;
    Ok(out)
}

/// Returns the whole new file. A password stays in place, with AES-256 whatever was used before. Scripts, programs and
/// attached files of the old one are left out.
pub fn append(data: &[u8], password: Option<&str>, pages: Vec<PdfPage>, at_start: bool) -> Result<Vec<u8>> {
    let mut doc = open(data, password)?;
    let before = traits(&doc);
    if before.pages == 0 {
        return Err(Error::PdfDamaged);
    }
    active::remove(&mut doc);
    // New objects are counted on from the highest number, and the library panics at the end of the range
    doc.max_id = doc.objects.keys().next_back().map_or(0, |id| id.0);
    if doc.max_id > u32::MAX / 2 {
        return Err(Error::PdfDamaged);
    }
    let added = pages.len();
    let root = doc.catalog()?.get(b"Pages")?.as_reference()?;
    let ids = add_pages(&mut doc, root, pages);
    let count = before.pages + added;
    let kids = doc.get_dictionary(root)?.get(b"Kids")?.clone();
    let mut kids = doc.dereference(&kids)?.1.as_array()?.clone();
    let at = if at_start { 0 } else { kids.len() };
    kids.splice(at..at, ids.into_iter().map(Object::from));
    let root = doc.get_dictionary_mut(root)?;
    root.set("Kids", kids);
    root.set("Count", count as i64);
    finish(doc, password.filter(|_| before.protected), count)
}
