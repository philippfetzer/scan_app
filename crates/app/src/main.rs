//! Me.Scan: one executable for the tray icon, the windows and short background tasks.
#![windows_subsystem = "windows"]

mod config;
mod correct;
mod device;
mod format;
mod i18n;
mod push;
mod shell;
mod tray;
mod ui;
mod updates;

fn main() {
    // Only the place in the code, the message could contain document names
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        if let Some(l) = i.location() {
            config::log(&format!("panic at {}:{}", l.file(), l.line()));
        }
        default(i);
    }));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let settings = config::Settings::load();
    i18n::select(settings.language.as_deref());
    let code = match args.first().map(String::as_str) {
        Some("--tray") => tray::run(),
        Some("--push") => push::run(args.get(1).map_or("", String::as_str)),
        Some("--check-update") => updates::run_quietly(),
        Some("--panel") => ui::panel::run(),
        Some("--firewall") => shell::configure_firewall(true),
        Some("--firewall-off") => shell::configure_firewall(false),
        _ => ui::run(&args),
    };
    std::process::exit(code);
}
