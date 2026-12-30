//! Asks before the window closes while something would get lost.
//!
//! The interface library cannot refuse to close, so our procedure is placed in front of the one of the window. It only
//! looks at the wish to close and passes on everything else. Everything here happens on the thread of the window.
use super::*;
use std::cell::{Cell, RefCell};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::WindowsAndMessaging::*,
};

thread_local! {
    static WINDOW: Cell<(HWND, WNDPROC)> = const { Cell::new((std::ptr::null_mut(), None)) };
    /// Something would get lost
    static HOLD: Cell<bool> = const { Cell::new(false) };
    static TELL: RefCell<Option<LocalSender<Msg>>> = const { RefCell::new(None) };
}

unsafe extern "system" fn procedure(w: HWND, m: u32, a: WPARAM, b: LPARAM) -> LRESULT {
    match m {
        // The cross, Alt+F4 and the taskbar ask with the first message, other programs such as our installer with the
        // second. The installer repeats it for a minute, so only a person is asked again and again.
        WM_SYSCOMMAND if a & 0xfff0 == SC_CLOSE as usize && HOLD.get() => return tell(true),
        WM_CLOSE if HOLD.get() => return tell(false),
        // Windows is shutting down and must not wait for us
        WM_ENDSESSION if a != 0 => HOLD.set(false),
        _ => {}
    }
    // SAFETY: the original procedure of this window, with the unchanged arguments of Windows.
    unsafe { CallWindowProcW(WINDOW.get().1, w, m, a, b) }
}

fn tell(person: bool) -> LRESULT {
    TELL.with_borrow(|t| t.as_ref().map(|t| t.send(Msg::Close(person))));
    0
}

/// Watches the window that belongs to this thread.
pub fn watch(window: HWND, sender: LocalSender<Msg>) {
    if WINDOW.get().1.is_some() {
        return;
    }
    TELL.set(Some(sender));
    // SAFETY: `window` belongs to this thread and lives as long as the process. Its procedure is known before ours can
    // be called.
    unsafe {
        let old = GetWindowLongPtrW(window, GWLP_WNDPROC);
        if old != 0 {
            WINDOW.set((window, std::mem::transmute::<isize, WNDPROC>(old)));
            SetWindowLongPtrW(window, GWLP_WNDPROC, procedure as *const () as isize);
        }
    }
}

pub fn hold(on: bool) {
    HOLD.set(on);
}

/// Windows leaves a window in the background if only its own process asks for it.
pub fn to_front() {
    let window = WINDOW.get().0;
    if !window.is_null() {
        // SAFETY: only brings our own window to the front.
        unsafe { SetForegroundWindow(window) };
    }
}

/// What would get lost
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Stake {
    /// A scan, print or export, which can be waited for or cancelled
    Running,
    /// A page or change that could not be saved yet
    Unsaved,
}

/// The user wants to close the window, but something was still running.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Leaving {
    Wait,
    /// The work was cancelled, only its end is missing
    Cancel,
}

impl Main {
    pub(super) fn at_stake(&self) -> Option<Stake> {
        let exporting = self.export.as_ref().is_some_and(|f| f.running.is_some());
        if self.scanning.is_some() || self.job.is_some() || exporting {
            Some(Stake::Running)
        } else if self.unsaved.is_some() || self.editor.as_ref().is_some_and(|e| e.dirty) {
            Some(Stake::Unsaved)
        } else {
            None
        }
    }

    /// Writes what is only waiting for a pause in typing. `false` if that fails.
    pub(super) fn flush(&mut self) -> bool {
        self.save_name();
        match self.editor.as_mut().map(Editor::flush) {
            Some(Err(e)) => {
                self.fail(i18n::document_error(&e));
                false
            }
            _ => true,
        }
    }

    /// Whether the window may close now. If not, the user is asked, by other programs only once.
    pub(super) fn may_close(&mut self, person: bool) -> bool {
        self.flush();
        let frame = self.editor.as_ref().is_some_and(Editor::unconfirmed);
        if self.at_stake().is_none() && !frame {
            return true;
        }
        if (person || !self.asked) && self.dialog != Some(Dialog::Close) {
            self.asked = true;
            if frame {
                self.ask_frame(Msg::Close(person));
            } else {
                self.dialog = Some(Dialog::Close);
            }
        }
        false
    }

    pub(super) fn close(&mut self, person: bool, c: &Ctx) {
        if self.may_close(person) {
            hold(false);
            let _ = c.close_window();
        }
    }

    pub(super) fn close_answered(&mut self, answer: ContentDialogResult, c: &Ctx) {
        let running = self.at_stake() == Some(Stake::Running);
        self.leaving = match (answer, running) {
            // The end of a print that is already being cancelled is not a failure
            (ContentDialogResult::Primary, true) if self.job.as_ref().is_some_and(|j| j.stopping) => {
                Some(Leaving::Cancel)
            }
            (ContentDialogResult::Primary, true) => Some(Leaving::Wait),
            (ContentDialogResult::Secondary, true) => Some(Leaving::Cancel),
            (ContentDialogResult::Primary, false) => {
                self.keep_scan_again(c);
                return self.close(true, c);
            }
            (ContentDialogResult::Secondary, false) => {
                hold(false);
                let _ = c.close_window();
                return;
            }
            _ => {
                self.leaving = None;
                return;
            }
        };
        if let Some(e) = &mut self.editor {
            e.stop_timer();
        }
        if answer == ContentDialogResult::Secondary {
            if let Some((cancel, _)) = &self.scanning {
                cancel.cancel();
            }
            if let Some(j) = &mut self.job {
                j.stopping = true;
                j.cancel.cancel();
            }
            if let Some(f) = &self.export {
                f.cancel.cancel();
            }
        }
        let text = t(if self.leaving == Some(Leaving::Cancel) {
            "print-stopping"
        } else {
            "close-waiting"
        });
        self.say(InfoBarSeverity::Informational, text, None);
    }

    /// After every change: closes the window once the work is done and decides whether it may close at all.
    pub(super) fn after_change(&mut self, c: &Ctx) {
        let stake = self.at_stake();
        if self.dialog == Some(Dialog::Close) && stake.is_none() {
            self.dialog = None;
        }
        if self.dialog.is_none() && stake != Some(Stake::Running) && self.leaving.take().is_some() {
            return self.close(true, c);
        }
        let e = self.editor.as_ref();
        let held = stake.is_some()
            || self.pc_name.is_some()
            || e.is_some_and(Editor::unconfirmed)
            || e.is_some_and(Editor::is_examining);
        if self.update == Search::Installing {
            let session = self.editor.as_ref().map(|e| e.session.id());
            if session != self.reopen {
                updates::reopen(session.as_deref());
                self.reopen = session;
            }
        }
        self.asked &= held;
        hold(held);
    }
}
