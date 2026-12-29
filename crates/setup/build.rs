//! Icon, version and manifest. Only the finished installer asks for administrator rights, tests do not need them.
#[path = "../app/resource.rs"]
mod resource;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=locales");
    println!("cargo:rerun-if-changed=setup.manifest");
    let manifest = format!("{}\\setup.manifest", std::env::var("CARGO_MANIFEST_DIR")?);
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:level='requireAdministrator' uiAccess='false'");
    println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{manifest}");
    // Never load a library that lies next to the installer in the download folder
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    resource::embed("Me.Scan Setup")
}
