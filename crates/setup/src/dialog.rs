//! The few windows of the installer, drawn by Windows itself.
use setup::{texts::Texts, wide};
use std::{io, sync::mpsc, time::Duration};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, S_OK, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::*,
        WindowsAndMessaging::{IDCANCEL, IDOK, PostMessageW, SendMessageW},
    },
};

fn show(title: &str, text: &str, button: Option<&str>, kind: Kind) -> i32 {
    let (name, title, text) = (wide(setup::NAME), wide(title), wide(text));
    let label = wide(button.unwrap_or_default());
    let buttons = [TASKDIALOG_BUTTON {
        nButtonID: IDOK,
        pszButtonText: label.as_ptr(),
    }];
    let mut c = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        // SAFETY: asks for our own module.
        hInstance: unsafe { GetModuleHandleW(std::ptr::null()) },
        dwFlags: TDF_POSITION_RELATIVE_TO_WINDOW,
        dwCommonButtons: if button.is_some() || matches!(kind, Kind::Working(_)) {
            TDCBF_CANCEL_BUTTON
        } else {
            TDCBF_CLOSE_BUTTON
        },
        pszWindowTitle: name.as_ptr(),
        pszMainInstruction: title.as_ptr(),
        pszContent: text.as_ptr(),
        cButtons: u32::from(button.is_some()),
        pButtons: buttons.as_ptr(),
        nDefaultButton: IDOK,
        ..Default::default()
    };
    // Icon 1 of our resources
    c.Anonymous1.pszMainIcon = if matches!(kind, Kind::Error) {
        TD_ERROR_ICON
    } else {
        std::ptr::without_provenance(1)
    };
    if let Kind::Working(done) = &kind {
        c.dwFlags |= TDF_SHOW_MARQUEE_PROGRESS_BAR | TDF_CALLBACK_TIMER;
        c.pfCallback = Some(progress);
        c.lpCallbackData = (&raw const *done) as isize;
    }
    let mut pressed = 0;
    // SAFETY: all texts and the receiver outlive the dialog.
    unsafe {
        TaskDialogIndirect(
            &raw const c,
            &raw mut pressed,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    pressed
}

enum Kind {
    Question,
    Error,
    Working(mpsc::Receiver<()>),
}

/// Closes the window as soon as the work is done. Until then "Cancel" is off, because a half step helps nobody.
unsafe extern "system" fn progress(w: HWND, what: u32, _: WPARAM, _: LPARAM, data: isize) -> i32 {
    // SAFETY: `show` keeps the receiver alive while the dialog is open.
    unsafe {
        if what == TDN_CREATED as u32 {
            SendMessageW(w, TDM_SET_PROGRESS_BAR_MARQUEE as u32, 1, 0);
            SendMessageW(w, TDM_ENABLE_BUTTON as u32, IDCANCEL as usize, 0);
        }
        let done = &*(data as *const mpsc::Receiver<()>);
        if what == TDN_TIMER as u32 && done.try_recv() != Err(mpsc::TryRecvError::Empty) {
            SendMessageW(w, TDM_ENABLE_BUTTON as u32, IDCANCEL as usize, 1);
            PostMessageW(w, TDM_CLICK_BUTTON as u32, IDCANCEL as usize, 0);
        }
    }
    S_OK
}

pub fn ask(t: &Texts, action: &str) -> bool {
    show(
        &t.get(&format!("{action}-title")),
        &t.get(&format!("{action}-text")),
        Some(&t.get(action)),
        Kind::Question,
    ) == IDOK
}

pub fn error(t: &Texts, key: &str) {
    show(&t.get("error-title"), &t.get(key), None, Kind::Error);
}

pub fn done(t: &Texts, what: &str) {
    show(
        &t.get(&format!("{what}-title")),
        &t.get(&format!("{what}-text")),
        None,
        Kind::Question,
    );
}

pub fn working(t: &Texts, action: &str, work: impl FnOnce() -> io::Result<()> + Send + 'static) -> io::Result<()> {
    let (tell, done) = mpsc::channel::<()>();
    let worker = std::thread::spawn(move || {
        let r = work();
        drop(tell);
        r
    });
    // Short work needs no window
    for _ in 0..10 {
        if worker.is_finished() {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    if !worker.is_finished() {
        show(&t.get(&format!("{action}-running")), "", None, Kind::Working(done));
    }
    worker.join().unwrap_or_else(|_| Err(io::Error::other("stopped")))
}
