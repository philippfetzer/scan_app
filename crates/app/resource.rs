//! Icons and version for all programs of this repository, used by their build scripts.
use std::{env, error::Error, fs, path::Path, process::Command};

pub fn embed(description: &str) -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=../app/assets");
    let out = env::var("OUT_DIR")?;
    let assets = format!("{}/../app/assets", env::var("CARGO_MANIFEST_DIR")?).replace('\\', "/");
    let version = env::var("CARGO_PKG_VERSION")?;
    let numbers = format!("{},0", version.replace('.', ","));
    let rc = format!("{out}/app.rc");
    fs::write(
        &rc,
        format!(
            r#"1 ICON "{assets}/app.ico"
2 ICON "{assets}/tray-light-taskbar.ico"
3 ICON "{assets}/tray-dark-taskbar.ico"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "{description}"
      VALUE "ProductName", "Me.Scan"
      VALUE "FileVersion", "{version}"
      VALUE "ProductVersion", "{version}"
      VALUE "LegalCopyright", "MIT License"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
        ),
    )?;
    let host = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let mut tools: Vec<_> = fs::read_dir(Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin"))?
        .flatten()
        .map(|e| e.path().join(host).join("rc.exe"))
        .filter(|p| p.exists())
        .collect();
    tools.sort();
    let res = format!("{out}/app.res");
    let ok = Command::new(tools.last().ok_or("rc.exe not found, install the Windows SDK")?)
        .args(["/nologo", "/fo", &res, &rc])
        .status()?
        .success();
    if !ok {
        return Err("rc.exe failed".into());
    }
    println!("cargo:rustc-link-arg-bins={res}");
    Ok(())
}
