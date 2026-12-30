//! All files of the app in one compressed block. Compression is part of Windows.
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    ffi::c_void,
    io::{Error, ErrorKind, Result},
    path::{Component, Path},
    ptr::{null, null_mut},
};
use windows_sys::Win32::Storage::Compression::*;

/// The runtime comes with more than Me.Scan uses. These files are for 3D scenes, web views, own text drawing and
/// machine learning, so they stay out.
const UNUSED: [&str; 4] = [
    "dwmscenei.dll",
    "dwritecore.dll",
    "microsoft.graphics.imaging.dll",
    "microsoft.web.webview2.core.dll",
];
/// What the app cannot start without. A runtime that changed its files must not go unnoticed.
const REQUIRED: [&str; 29] = [
    "mescan.exe",
    "uninstall.exe",
    "license.txt",
    "third-party.txt",
    "coremessagingxp.dll",
    "dcompi.dll",
    "dwmcorei.dll",
    "marshal.dll",
    "microsoft.directmanipulation.dll",
    "microsoft.inputstatemanager.dll",
    "microsoft.internal.frameworkudk.dll",
    "microsoft.ui.composition.ossupport.dll",
    "microsoft.ui.dll",
    "microsoft.ui.input.dll",
    "microsoft.ui.pri",
    "microsoft.ui.windowing.core.dll",
    "microsoft.ui.windowing.dll",
    "microsoft.ui.xaml.controls.dll",
    "microsoft.ui.xaml.controls.pri",
    "microsoft.ui.xaml.dll",
    "microsoft.ui.xaml.internal.dll",
    "microsoft.ui.xaml.phone.dll",
    "microsoft.windows.applicationmodel.resources.dll",
    "microsoft.windowsappruntime.dll",
    "microsoft.windowsappruntime.pri",
    "mrm.dll",
    "resources.pri",
    "winuiedit.dll",
    "wuceffectsi.dll",
];
const LANGUAGES: [&str; 10] = [
    "de-de", "en-us", "es-es", "fr-fr", "hi-in", "it-it", "ja-jp", "ko-kr", "pt-br", "zh-cn",
];
const MAX_SIZE: usize = 512 * 1024 * 1024;

fn bad(text: &str) -> Error {
    Error::new(ErrorKind::InvalidData, text)
}

/// Relative names of everything that belongs into the installer, from the output folder of the build
pub fn collect(build: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    let mut add = |folder: &str, wanted: &dyn Fn(&str) -> bool| -> Result<()> {
        for e in std::fs::read_dir(build.join(folder))? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            if e.file_type()?.is_file() && wanted(&name.to_ascii_lowercase()) {
                names.push(if folder.is_empty() {
                    name
                } else {
                    format!("{folder}\\{name}")
                });
            }
        }
        Ok(())
    };
    add("", &|n| {
        (n.ends_with(".dll") || n.ends_with(".pri") || n == "mescan.exe") && !UNUSED.contains(&n)
    })?;
    add(r"Microsoft.UI.Xaml\Assets", &|_| true)?;
    for e in std::fs::read_dir(build)? {
        let name = e?.file_name().to_string_lossy().into_owned();
        if LANGUAGES.contains(&name.to_ascii_lowercase().as_str()) {
            add(&name, &|n| n.ends_with(".mui"))?;
        }
    }
    names.sort();
    Ok(names)
}

/// A name that stays inside its folder
pub fn is_plain(name: &str) -> bool {
    !name.is_empty()
        && !name.contains([':', '/', '*', '?', '"'])
        && Path::new(name).components().all(|c| matches!(c, Component::Normal(_)))
}

pub fn pack(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut raw = (files.len() as u32).to_le_bytes().to_vec();
    for (name, d) in files {
        raw.extend((name.len() as u16).to_le_bytes());
        raw.extend(name.as_bytes());
        raw.extend((d.len() as u64).to_le_bytes());
    }
    for (_, d) in files {
        raw.extend(d);
    }
    unpack_raw(&raw)?;
    let mut out = (raw.len() as u64).to_le_bytes().to_vec();
    out.extend(Sha256::digest(&raw));
    out.extend(compress(&raw)?);
    Ok(out)
}

/// Checks everything before the first file is written.
pub fn unpack(d: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    let (size, rest) = d.split_first_chunk::<8>().ok_or_else(|| bad("too short"))?;
    let (sum, packed) = rest.split_first_chunk::<32>().ok_or_else(|| bad("too short"))?;
    let size = usize::try_from(u64::from_le_bytes(*size)).map_err(|_| bad("too large"))?;
    if size > MAX_SIZE {
        return Err(bad("too large"));
    }
    let raw = decompress(packed, size)?;
    if Sha256::digest(&raw)[..] != sum[..] {
        return Err(bad("damaged"));
    }
    unpack_raw(&raw)
}

fn unpack_raw(raw: &[u8]) -> Result<Vec<(String, Vec<u8>)>> {
    let mut rest = raw;
    let mut next = |n: usize| -> Result<&[u8]> {
        let (a, b) = rest.split_at_checked(n).ok_or_else(|| bad("too short"))?;
        rest = b;
        Ok(a)
    };
    let number = |d: &[u8]| d.iter().rev().fold(0u64, |n, b| n << 8 | u64::from(*b)) as usize;
    let count = number(next(4)?);
    let mut list = Vec::new();
    for _ in 0..count {
        let n = number(next(2)?);
        let name = std::str::from_utf8(next(n)?).map_err(|_| bad("name"))?.to_owned();
        if !is_plain(&name) {
            return Err(bad("name"));
        }
        list.push((name, number(next(8)?)));
    }
    let files = list
        .into_iter()
        .map(|(name, size)| Ok((name, next(size)?.to_vec())))
        .collect::<Result<Vec<_>>>()?;
    let names: BTreeSet<String> = files.iter().map(|f| f.0.to_ascii_lowercase()).collect();
    if !rest.is_empty() || names.len() != files.len() || files.iter().any(|f| f.1.is_empty()) {
        return Err(bad("content"));
    }
    if let Some(missing) = REQUIRED.iter().find(|r| !names.contains(**r)) {
        return Err(bad(missing));
    }
    Ok(files)
}

fn compress(d: &[u8]) -> Result<Vec<u8>> {
    let (mut h, mut n) = (null_mut(), 0);
    // A larger window finds more repetitions
    let block = 64u32 * 1024 * 1024;
    let mut out = vec![0; d.len() + d.len() / 8 + 1024];
    // SAFETY: all sizes belong to their buffers, the handle is closed once.
    unsafe {
        if CreateCompressor(COMPRESS_ALGORITHM_LZMS, null(), &raw mut h) == 0 {
            return Err(Error::last_os_error());
        }
        SetCompressorInformation(h, COMPRESS_INFORMATION_CLASS_BLOCK_SIZE, (&raw const block).cast(), 4);
        let ok = Compress(
            h,
            d.as_ptr().cast::<c_void>(),
            d.len(),
            out.as_mut_ptr().cast(),
            out.len(),
            &raw mut n,
        );
        let e = Error::last_os_error();
        CloseCompressor(h);
        if ok == 0 {
            return Err(e);
        }
    }
    out.truncate(n);
    Ok(out)
}

fn decompress(d: &[u8], size: usize) -> Result<Vec<u8>> {
    let (mut h, mut n) = (null_mut(), 0);
    let mut out = vec![0; size];
    // SAFETY: as above.
    unsafe {
        if CreateDecompressor(COMPRESS_ALGORITHM_LZMS, null(), &raw mut h) == 0 {
            return Err(Error::last_os_error());
        }
        let ok = Decompress(h, d.as_ptr().cast(), d.len(), out.as_mut_ptr().cast(), size, &raw mut n);
        CloseDecompressor(h);
        if ok == 0 || n != size {
            return Err(bad("damaged"));
        }
    }
    Ok(out)
}

/// A minimal valid content for tests
pub fn sample(mark: &str) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<_> = REQUIRED
        .iter()
        .map(|n| ((*n).to_owned(), format!("{n} {mark}").into_bytes()))
        .collect();
    files.push((
        r"de-DE\Microsoft.ui.xaml.dll.mui".into(),
        mark.repeat(1000).into_bytes(),
    ));
    files
}
