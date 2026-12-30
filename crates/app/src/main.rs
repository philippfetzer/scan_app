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
    let args: Vec<String> = std::env::args().skip(1).collect();
    // With administrator rights: touches nothing that belongs to the user, not even the settings
    match args.first().map(String::as_str) {
        Some("--firewall") => std::process::exit(shell::configure_firewall(true)),
        Some("--firewall-off") => std::process::exit(shell::configure_firewall(false)),
        // Reads one unknown PDF with little memory, see `document::guard`
        Some("--check-pdf") => std::process::exit(document::guard::serve()),
        _ => {}
    }
    // The start menu begins in the program folder, and every program we start would keep it in use. Then an update could not
    // replace it.
    let _ = std::env::set_current_dir(shell::system_folder());
    // Without a path no PDF is read at all
    document::guard::use_program(std::env::current_exe().unwrap_or_default(), &["--check-pdf"]);
    // Only the place in the code, the message could contain document names
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        if let Some(l) = i.location() {
            config::log(&format!("panic at {}:{}", l.file(), l.line()));
        }
        default(i);
    }));
    let settings = config::Settings::load();
    i18n::select(settings.language.as_deref());
    let code = match args.first().map(String::as_str) {
        Some("--tray") => tray::run(),
        Some("--push") => push::run(args.get(1).map_or("", String::as_str)),
        Some("--check-update") => updates::run_quietly(),
        Some("--panel") => ui::panel::run(),
        _ => ui::run(&args),
    };
    shell::leave(code)
}
