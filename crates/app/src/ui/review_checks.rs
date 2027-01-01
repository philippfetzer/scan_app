use super::*;
use image::{DynamicImage, Rgb, RgbImage};

fn session(store: &Store, name: &str) -> Editor {
    let mut s = store.create(name).unwrap();
    let image = DynamicImage::ImageRgb8(RgbImage::from_pixel(100, 100, Rgb([200, 0, 0])));
    let data = document::imaging::encode_jpeg(&image, 90).unwrap();
    s.add(0, &data, 300).unwrap();
    Editor::new(s, store.clone())
}
pub(super) fn main_state(label: &str) -> (Main, Store) {
    let folder = std::env::temp_dir().join(format!("MeScan-UI-{label}-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    let st = Store::new(folder).unwrap();
    let m = Main {
        settings: Settings::default(),
        store: Some(st.clone()),
        tab: Tab::Scan,
        room: place::Room::primary(),
        size: WindowSize {
            width: 1180.,
            height: 780.,
        },
        condition: None,
        trouble: None,
        checking: false,
        check: 0,
        notice: None,
        dialog: None,
        after: None,
        leaving: None,
        asked: false,
        unreadable: false,
        pc_name: None,
        name_timer: None,
        searching: false,
        found: None,
        address: String::new(),
        sessions: vec![],
        covers: sessions::Covers::default(),
        editor: Some(session(&st, "A")),
        active_export: Some((1, CancelToken::new())),
        export: Some(Form {
            job: 1,
            keep: true,
            running: Some(1),
            ..Default::default()
        }),
        scanning: None,
        unsaved: None,
        print: Default::default(),
        job: None,
        nozzle: None,
        rules: (0, None),
        update: Search::Idle,
        offer: None,
        reopen: None,
        text_languages: vec![],
    };
    (m, st)
}

#[test]
fn late_success_must_not_delete_b() {
    let (mut m, st) = main_state("late");
    // Navigation while exporting A, open B's export form, uncheck Keep. Then A reports success.
    let job = running(&m);
    assert!(m.close_session());
    assert_eq!(m.at_stake(), Some(closing::Stake::Running));
    let b = session(&st, "B");
    let id = b.session.id();
    m.editor = Some(b);
    m.export = Some(Form {
        keep: false,
        ..Default::default()
    });
    m.exported(
        job,
        Ok(export::Output {
            path: PathBuf::from("A.pdf"),
            no_text: false,
        }),
    );
    assert!(m.active_export.is_none());
    drop(m);
    let exists = st.open(&id).is_ok();
    std::fs::remove_dir_all(st.folder()).unwrap();
    assert!(exists, "B was removed when A completed");
}
#[test]
fn a_late_answer_of_the_former_printer_does_not_count() {
    let (mut m, st) = main_state("former");
    (m.checking, m.check) = (true, ticket());
    let old = m.check;
    m.forget_condition();
    assert!(!m.checking, "the new printer is asked at once");
    (m.checking, m.check) = (true, ticket());
    let new = m.check;
    m.checked(old, Err(printer::Error::Unreachable));
    assert!(m.checking && m.trouble.is_none());
    m.checked(new, Err(printer::Error::Unreachable));
    assert!(!m.checking && m.trouble.is_some());
    drop(m);
    std::fs::remove_dir_all(st.folder()).unwrap();
}
#[test]
fn page_added_during_export_must_survive() {
    let (mut m, st) = main_state("more");
    m.export.as_mut().unwrap().keep = false;
    let job = running(&m);
    let s = &mut m.editor.as_mut().unwrap().session;
    let id = s.id();
    let data = s.original(&s.data.pages[0].id).unwrap();
    s.add(1, &data, 300).unwrap();
    m.exported(
        job,
        Ok(export::Output {
            path: PathBuf::from("A-page-1.pdf"),
            no_text: false,
        }),
    );
    drop(m);
    let count = st.open(&id).map_or(0, |s| s.data.pages.len());
    std::fs::remove_dir_all(st.folder()).unwrap();
    assert_eq!(count, 2, "new page lost");
}
#[test]
fn print_snapshot_must_honor_later_redactions() {
    let (mut m, st) = main_state("print");
    let e = m.editor.as_mut().unwrap();
    m.print.source = Some(print::Source::Session(e.pages()));
    e.session.data.pages[0].steps.redact.push([0., 0., 1., 1.]);
    e.session.touch().unwrap();
    let Some(print::Source::Session(p)) = m.current_source(m.print.source.clone().unwrap()) else {
        panic!()
    };
    let red = p.finished(&p.pages[0]).unwrap().get_pixel(50, 50)[0];
    drop(m);
    std::fs::remove_dir_all(st.folder()).unwrap();
    assert_eq!(red, 0, "old print source is unredacted");
}

fn running(m: &Main) -> export::Job {
    let e = m.editor.as_ref().unwrap();
    let f = m.export.as_ref().unwrap();
    export::Job {
        id: f.job,
        session: e.session.id(),
        snapshot: e.session.data.clone(),
        keep: f.keep,
    }
}

#[test]
fn unchanged_session_can_be_deleted_only_on_request() {
    let (mut m, st) = main_state("confirmed");
    m.export.as_mut().unwrap().keep = false;
    let job = running(&m);
    let id = job.session.clone();
    m.exported(
        job,
        Ok(export::Output {
            path: "file.pdf".into(),
            no_text: false,
        }),
    );
    assert!(!st.folder().join(id).exists());
    std::fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn replacing_a_page_tracks_identity_after_reordering() {
    let (mut m, st) = main_state("replace");
    let e = m.editor.as_mut().unwrap();
    let original = e.page().unwrap().id.clone();
    let bytes = e.session.original(&original).unwrap();
    let mut target = editor::Target {
        purpose: Purpose::Replace,
        session: Some(e.session.id()),
        page: Some(original.clone()),
        dpi: 600,
        wish: crate::correct::Wish {
            profile: config::Profile::Photo,
            straighten: true,
            crop: true,
        },
    };
    let other = e.session.add(0, &bytes, 300).unwrap();
    assert_eq!(e.insert_scan(&target, &bytes).unwrap(), 1);
    assert_eq!(e.session.data.pages[0].id, other.id);
    assert_eq!(e.session.data.pages[1].dpi, 600);
    assert!(!e.session.data.pages.iter().any(|p| p.id == original));
    assert!(e.insert_scan(&target, &bytes).is_err());
    target.session = Some("unrelated".into());
    assert!(e.insert_scan(&target, &bytes).is_err());
    drop(m);
    std::fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn countdown_and_empty_ocr_cannot_discard_scans() {
    let (mut m, st) = main_state("no-text");
    let e = m.editor.as_mut().unwrap();
    let tick = e.tick_id;
    e.countdown = Some(1);
    e.stop_timer();
    assert_ne!(tick, e.tick_id);
    assert_eq!(e.countdown, None);
    m.export.as_mut().unwrap().keep = false;
    let job = running(&m);
    let id = job.session.clone();
    m.exported(
        job,
        Ok(export::Output {
            path: "empty.pdf".into(),
            no_text: true,
        }),
    );
    drop(m);
    let session = st.open(&id).unwrap();
    assert!(!session.data.exported);
    assert_eq!(session.data.pages.len(), 1);
    drop(session);
    std::fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn filenames_use_capture_zone_across_midnight() {
    assert_eq!(crate::format::file_stamp(0, Some(-60)), "1969-12-31 23.00.00");
    assert_eq!(crate::format::file_stamp(0, Some(330)), "1970-01-01 05.30.00");
}

#[test]
fn closing_flushes_pending_edits_and_rejects_stale_cleanup() {
    let (mut m, st) = main_state("flush");
    let e = m.editor.as_mut().unwrap();
    let id = e.session.id();
    e.session.data.exported = true;
    e.session.save().unwrap();
    let exported = e.session.data.clone();
    e.session.data.name = "pending".into();
    e.dirty = true;
    drop(m);
    assert_eq!(st.delete_if(&id, Some(&exported)), Err(document::Error::InUse));
    let s = st.open(&id).unwrap();
    assert_eq!(s.data.name, "pending");
    assert!(!s.data.exported);
    drop(s);
    std::fs::remove_dir_all(st.folder()).unwrap();
}

fn finish(m: Main, st: &Store) {
    drop(m);
    std::fs::remove_dir_all(st.folder()).unwrap();
}

#[test]
fn a_placed_black_box_is_never_dropped_silently() {
    let (mut m, st) = main_state("frame");
    m.export = None;
    m.active_export = None;
    let e = m.editor.as_mut().unwrap();
    let bytes = e.session.original(&e.page().unwrap().id.clone()).unwrap();
    e.session.add(1, &bytes, 300).unwrap();
    e.open_frame(false);
    let leaving: [fn() -> Msg; 9] = [
        || Msg::Edit(editor::Edit::Remove),
        || Msg::Edit(editor::Edit::Tool(Some(true))),
        || Msg::PrintSession,
        || Msg::OpenExport,
        || Msg::CloseSession,
        || Msg::Tab(Tab::Print),
        || Msg::Request("print".into()),
        || Msg::Edit(editor::Edit::Select(1)),
        || Msg::Edit(editor::Edit::Tool(None)),
    ];
    for l in leaving {
        assert!(m.guard(l()).is_none());
        assert!(m.dialog.take() == Some(Dialog::Frame) && m.after.take().is_some());
    }
    assert!(!m.may_close(true) && m.dialog.take() == Some(Dialog::Frame));
    // Nothing is lost here
    assert!(m.guard(Msg::Tab(Tab::Scan)).is_some());
    assert!(m.guard(Msg::Edit(editor::Edit::Select(0))).is_some());
    // The next black box is only an offer
    let e = m.editor.as_mut().unwrap();
    e.apply().unwrap();
    assert_eq!(e.page().unwrap().steps.redact.len(), 1);
    for l in leaving {
        assert!(m.guard(l()).is_some());
    }
    assert!(m.may_close(true));
    // An unchanged cropping frame is none either
    m.editor.as_mut().unwrap().open_frame(true);
    assert!(m.guard(Msg::OpenExport).is_some());
    finish(m, &st);
}

#[test]
fn running_work_keeps_the_window_open() {
    let (mut m, st) = main_state("closing");
    // An export is running
    assert_eq!(m.at_stake(), Some(closing::Stake::Running));
    // The installer asks every half second, the user only once
    assert!(!m.may_close(false) && m.dialog.take() == Some(Dialog::Close));
    assert!(!m.may_close(false) && m.dialog.is_none());
    assert!(!m.may_close(true) && m.dialog.take() == Some(Dialog::Close));
    m.export = None;
    assert!(!m.may_close(true));
    m.active_export = None;
    assert!(m.may_close(true) && m.may_close(false));
    m.scanning = Some((CancelToken::new(), Phase::Scanning));
    assert!(!m.may_close(true));
    m.scanning = None;
    m.job = Some(PrintJob::new(CancelToken::new()));
    assert!(!m.may_close(true));
    m.job = None;
    assert!(m.may_close(true));
    // An edit is saved before closing
    let e = m.editor.as_mut().unwrap();
    e.session.data.name = "typed".into();
    e.dirty = true;
    assert!(m.may_close(false) && !m.editor.as_ref().unwrap().dirty);
    finish(m, &st);
}

#[test]
fn a_failure_ends_waiting_for_the_end() {
    let (mut m, st) = main_state("waiting");
    m.leaving = Some(closing::Leaving::Wait);
    m.say(InfoBarSeverity::Informational, "still running", None);
    assert_eq!(m.leaving, Some(closing::Leaving::Wait));
    m.fail("disk full");
    assert_eq!(m.leaving, None);
    finish(m, &st);
}

#[test]
fn undo_disappears_with_its_session() {
    let (mut m, st) = main_state("undo");
    m.say(InfoBarSeverity::Informational, "removed", Some(Action::Undo));
    assert!(m.close_session());
    assert!(m.notice.is_none());
    finish(m, &st);
}

#[test]
fn nothing_starts_while_the_installer_runs() {
    let (mut m, st) = main_state("installer");
    assert!(!m.installing() && m.notice.is_none());
    m.update = Search::Installing;
    assert!(m.installing() && m.notice.is_some());
    finish(m, &st);
}

#[test]
fn a_new_page_is_corrected_before_the_window_closes() {
    let (mut m, st) = main_state("examining");
    m.export = None;
    m.active_export = None;
    let e = m.editor.as_mut().unwrap();
    let bytes = e.session.original(&e.page().unwrap().id.clone()).unwrap();
    let target = editor::Target {
        purpose: Purpose::NewPage,
        session: Some(e.session.id()),
        page: None,
        dpi: 300,
        wish: crate::correct::Wish {
            profile: config::Profile::Document,
            straighten: true,
            crop: true,
        },
    };
    e.insert_scan(&target, &bytes).unwrap();
    assert!(e.is_examining());
    assert!(m.may_close(false) && !m.editor.as_ref().unwrap().is_examining());
    finish(m, &st);
}
