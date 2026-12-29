//! Places the Windows App Runtime next to the executable and embeds icons and version.
mod resource;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    windows_reactor_setup::as_self_contained();
    println!("cargo:rerun-if-changed=locales");
    resource::embed("Me.Scan")
}
