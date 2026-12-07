use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc,
};
use std::time::Duration;

use anyhow::{Context, Result};
use gtk4::{self as gtk, gdk, prelude::*};
use rsclip_core::{
    Database,
    models::{EntryData, EntryFilter, EntryKind},
};

use crate::actions::{self, clipboard, ocr, refresh, selection};
use crate::state::{
    AfterCopy, AppState, AppView, CopyRequest, CopySource, ListRequest, ListResults,
    PreviewRequest, PreviewResponse, WorkerRequest, WorkerResponse, WriteOp, crate_struct,
};

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(8);
thread_local! { static TARGET: RefCell<Weak<AppState>> = const { RefCell::new(Weak::new()) }; }

crate_struct!(Workers;
    list_tx: mpsc::Sender<WorkerRequest>; copy_tx: mpsc::Sender<CopyRequest>;
    preview_tx: mpsc::Sender<PreviewRequest>; list_generation: Arc<AtomicU64>;
    rx: mpsc::Receiver<WorkerResponse>);

type DbConn = Option<Result<Database, String>>;

macro_rules! worker {
    ($name:literal; $p:expr; $tx:expr; |$c:ident, $dp:ident, $first:pat_param, $rx:ident, $out:ident| $body:expr) => {{
        let (rtx, $rx) = mpsc::channel();
        let ($dp, $out) = ($p, $tx);
        std::thread::Builder::new()
            .name($name.into())
            .spawn(move || {
                let mut $c = None;
                while let Ok($first) = $rx.recv() {
                    if !$body {
                        break;
                    }
                }
            })
            .with_context(|| concat!("starting ", $name))?;
        rtx
    }};
}
macro_rules! fns {
    ($( $vis:vis $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( $vis fn $f($($a: $t),*) -> $r { $b } )*
    };
}

fns!(
    pub(crate) report(st: &Rc<AppState>, label: &str, res: Result<()>) -> () => if let Err(e) = res { actions::set_footer(st, &format!("{label}: {e:#}")); };
    pub(crate) switch_view(s: &Rc<AppState>, view: AppView, force: bool) -> Result<()> => {
        if !force && s.r.view.get() == view { return Ok(()); }
        s.r.view.set(view); s.query.borrow_mut().clear(); s.search_entry.set_text("");
        s.search_entry.set_placeholder_text(Some(&crate::window::search_placeholder(s, view)));
        actions::update_mode_controls(s); refresh::refresh_entries(s)
    };
    send_list(s: &Rc<AppState>, req: WorkerRequest) -> Result<()> => s.w.list_tx.send(req).map_err(|_| anyhow::anyhow!("list worker stopped"));
    pub(crate) queue_list(s: &Rc<AppState>, req: ListRequest) -> Result<()> => send_list(s, WorkerRequest::List(req));
    pub(crate) queue_write(s: &Rc<AppState>, op: WriteOp) -> Result<()> => send_list(s, WorkerRequest::Write(op));
    send_resp(tx: &mpsc::Sender<WorkerResponse>, resp: WorkerResponse) -> bool => {
        if tx.send(resp).is_err() { return false; }
        gtk::glib::MainContext::default().invoke_with_priority(gtk::glib::Priority::DEFAULT, drain_responses);
        true
    };
    drain_responses() -> () => {
        let Some(s) = TARGET.with(|t| t.borrow().upgrade()) else { return };
        while let Ok(resp) = s.w.rx.try_recv() {
            match resp {
                WorkerResponse::List(r, res) if r.generation == s.w.list_generation.load(Ordering::Relaxed) && r.view == s.r.view.get() && r.query == *s.query.borrow() && r.filter == *s.filter.borrow() && r.sort == s.r.sort.get() => {
                    match res { Ok(v) => refresh::apply_window_results(&s, &r, v), Err(e) => actions::set_footer(&s, &format!("List refresh failed: {e}")) }
                }
                WorkerResponse::List(..) => {}
                WorkerResponse::Copy(t, th, ser, r) => clipboard::finish_copy(&s, t, th, ser, r),
                WorkerResponse::Preview(p) => crate::components::preview::apply_preview_response(&s, p),
                WorkerResponse::WriteError(e) => actions::set_footer(&s, &format!("Update failed: {e}")),
            }
        }
    };
    set_filter(s: &Rc<AppState>, f: EntryFilter) -> () => {
        *s.filter.borrow_mut() = f;
        let same = s.filter_select.selected() == f as u32;
        s.filter_select.set_selected(f as u32);
        if same { report(s, "Filter failed", refresh::refresh_entries(s)); }
    };
    queue_active_copy(s: &Rc<AppState>, paste: bool) -> () => {
        let (et, st, err) = if paste { (AfterCopy::PasteNow, AfterCopy::PasteNow, "Paste failed") } else { (AfterCopy::REPORT_ENTRY, AfterCopy::REPORT_SECRET, "Copy failed") };
        let r = if s.is_cb() { s.current_entry().map_or(Ok(()), |e| clipboard::queue_entry_copy(s, e.id, et)) } else { s.current_secret().map_or(Ok(()), |x| clipboard::queue_secret_copy(s, &x, st)) };
        report(s, err, r);
    };
);

pub(crate) fn start_workers(db: PathBuf) -> Result<Workers> {
    let (tx, rx) = mpsc::channel();
    let list_generation = Arc::new(AtomicU64::new(0));
    let g = Arc::clone(&list_generation);
    let list_tx = worker!("rsclip-list"; db.clone(); tx.clone(); |c, p, first, rx, tx| run_list_batch(&mut c, &p, first, &rx, &tx, &g));
    let copy_tx = worker!("rsclip-copy"; db.clone(); tx.clone(); |c, p, (src, then, ser), _rx, tx| {
        let res = match &src {
            CopySource::Entry(id) => with_db(&mut c, &p, |d| rsclip_core::paste::copy_entry(&d.get_entry(*id)?.context("entry no longer exists")?)),
            CopySource::Secret { value, .. } | CopySource::Text(value) => rsclip_core::paste::write_clipboard("text/plain", value.as_bytes()).map_err(|e| format!("{e:#}")),
        };
        send_resp(&tx, WorkerResponse::Copy(src.touch(), then, ser, res))
    });
    let preview_tx = worker!("rsclip-preview"; db; tx; |c, p, first, rx, tx| {
        let request: PreviewRequest = rx.try_iter().last().unwrap_or(first);
        let lim = if matches!(request.entry.data, EntryData::File { .. }) { crate::components::preview::MAX_PREVIEW_READ_BYTES + 1 } else { crate::components::preview::MAX_PREVIEW_BYTES + 1 };
        let load = with_db(&mut c, &p, |d| Ok(d.get_text_preview(request.entry.id, lim)?.map(|s| crate::components::preview::prepare_preview_load(&request.entry, s))));
        if load.is_err() { c = None; }
        send_resp(&tx, WorkerResponse::Preview(PreviewResponse { request, load }))
    });
    Ok(Workers {
        list_tx,
        copy_tx,
        preview_tx,
        list_generation,
        rx,
    })
}

pub(crate) fn connect(s: &Rc<AppState>, w: &gtk::ApplicationWindow) {
    use crate::components::on;
    TARGET.with(|t| *t.borrow_mut() = Rc::downgrade(s));
    drain_responses();
    on!(s.history_button => connect_clicked(s => |st, _| report(&st, "Switch failed", switch_view(&st, AppView::Clipboard, true))));
    on!(s.secrets_button => connect_clicked(s => |st, _| report(&st, "Switch failed", switch_view(&st, AppView::Secrets, true))));
    on!(s.ocr_button => connect_clicked(s => |st, _| if let Some(e) = st.current_entry().filter(|e| e.kind == EntryKind::Image) { report(&st, "OCR failed", ocr::run_ocr_for_entry(&st, e.id)); }));
    on!(s.list_adjustment => connect_value_changed(s => |st, _| report(&st, "Scroll failed", refresh::refresh_window_for_scroll(&st))));
    on!(s.filter_select => connect_selected_notify(s => |st, dd| {
        *st.filter.borrow_mut() = EntryFilter::ALL.get(dd.selected() as usize).copied().unwrap_or_default();
        report(&st, "Filter failed", refresh::refresh_entries(&st));
    }));
    on!(s.list => connect_row_selected(s => |st, _, row| {
        selection::mark_selected_row(row);
        if !st.r.virtual_list_update.get() { selection::schedule_preview_for_current_selection(&st); }
    }));
    on!(s.list => connect_row_activated(s => |st, _, row| {
        let r = if st.is_cb() {
            st.entry_at(row).map_or(Ok(()), |e| clipboard::queue_entry_copy(&st, e.id, AfterCopy::PasteNow))
        } else {
            st.secret_at(row).map_or(Ok(()), |s| clipboard::queue_secret_copy(&st, &s, AfterCopy::PasteNow))
        };
        report(&st, "Paste failed", r);
    }));
    let pend = Rc::new(RefCell::new(None::<gtk::glib::SourceId>));
    on!(s.search_entry => connect_search_changed(s => |st, entry| {
        let text = entry.text().to_string();
        st.next_list_gen();
        if let Some(id) = pend.borrow_mut().take() { id.remove(); }
        if *st.query.borrow() == text { return; }
        *st.query.borrow_mut() = text;
        let (st2, p2) = (Rc::clone(&st), Rc::clone(&pend));
        *pend.borrow_mut() = Some(gtk::glib::timeout_add_local_once(SEARCH_DEBOUNCE, move || {
            let _ = p2.borrow_mut().take();
            let req = st2.list_req(st2.next_list_gen(), 0, refresh::search_window_row_count(&st2), 0, false, None);
            actions::set_footer(&st2, if queue_list(&st2, req).is_ok() { "Searching…" } else { "List worker stopped" });
        }));
    }));
    connect_keyboard(s, w);
}

fn with_db<T>(
    conn: &mut DbConn,
    p: &Path,
    f: impl FnOnce(&Database) -> Result<T>,
) -> Result<T, String> {
    let r = conn
        .get_or_insert_with(|| Database::open(p).map_err(|e| format!("{e:#}")))
        .as_ref()
        .map_err(Clone::clone)
        .and_then(|d| f(d).map_err(|e| format!("{e:#}")));
    if conn.as_ref().is_some_and(Result::is_err) {
        *conn = None;
    }
    r
}

fn run_list_batch(
    conn: &mut DbConn,
    p: &Path,
    first: WorkerRequest,
    rx: &mpsc::Receiver<WorkerRequest>,
    tx: &mpsc::Sender<WorkerResponse>,
    g: &Arc<AtomicU64>,
) -> bool {
    let (mut list_req, mut werr) = (None, None);
    for msg in std::iter::once(first).chain(rx.try_iter()) {
        match msg {
            WorkerRequest::Write(op) => {
                if let Err(e) = with_db(conn, p, |d| op.apply(d)) {
                    werr = Some(e);
                }
            }
            WorkerRequest::List(req) => list_req = Some(req),
        }
    }
    let listed = list_req.is_none_or(|req| {
        let res = with_db(conn, p, |d| load_cancellable_list(d, &req, g));
        send_resp(tx, WorkerResponse::List(req, res))
    });
    if !listed {
        return false;
    }
    werr.is_none_or(|e| send_resp(tx, WorkerResponse::WriteError(e)))
}

fn load_cancellable_list(
    db: &Database,
    r: &ListRequest,
    g: &Arc<AtomicU64>,
) -> Result<ListResults> {
    if g.load(Ordering::Relaxed) != r.generation {
        anyhow::bail!("search superseded");
    }
    let (cur, want) = (Arc::clone(g), r.generation);
    db.connection()
        .progress_handler(100, Some(move || cur.load(Ordering::Relaxed) != want));
    let (s, l, k) = (r.requested_start, r.row_limit, r.known_total);
    let res = match r.view {
        AppView::Clipboard => load_page(
            s,
            l,
            k,
            |o| db.list_entry_summaries_page(&r.query, r.filter, r.sort, l, o),
            || db.count_entries(&r.query, r.filter),
        )
        .map(|(t, st, v)| ListResults::Clipboard(t, st, v)),
        AppView::Secrets => load_page(
            s,
            l,
            k,
            |o| db.list_secrets_page(&r.query, l, o),
            || db.count_secrets(&r.query),
        )
        .map(|(t, st, v)| ListResults::Secrets(t, st, v)),
    };
    db.connection().progress_handler(0, None::<fn() -> bool>);
    res
}

fn load_page<T>(
    mut st: usize,
    lim: usize,
    known: Option<usize>,
    mut f: impl FnMut(usize) -> Result<Vec<T>>,
    mut cnt: impl FnMut() -> Result<usize>,
) -> Result<(usize, usize, Vec<T>)> {
    let mut items = f(st)?;
    let total = if items.is_empty() && st > 0 && known.is_some() {
        let actual = cnt()?;
        st = st.min(actual.saturating_sub(lim));
        if actual > 0 {
            items = f(st)?;
        }
        actual
    } else if let Some(t) = known {
        t
    } else if st == 0 && items.len() < lim {
        items.len()
    } else {
        cnt()?
    };
    Ok((total, st, items))
}

fn connect_keyboard(s: &Rc<AppState>, w: &gtk::ApplicationWindow) {
    use gdk::Key as K;
    let ctrl = gtk::EventControllerKey::new();
    ctrl.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (st, win) = (Rc::clone(s), w.clone());
    ctrl.connect_key_pressed(move |_, key, _, mods| {
        if st.r.prompt_active.get() {
            return gtk::glib::Propagation::Proceed;
        }
        let (c, cb) = (mods.contains(gdk::ModifierType::CONTROL_MASK), st.is_cb());
        let other = if cb {
            AppView::Secrets
        } else {
            AppView::Clipboard
        };
        match (key.to_lower(), c) {
            (K::Tab, false) => report(&st, "Switch failed", switch_view(&st, other, false)),
            (K::Down, false) => selection::move_selection(&st, 1),
            (K::Up, false) => selection::move_selection(&st, -1),
            (K::Escape, _) => crate::window::hide_overlay(&st, &win),
            (K::Return | K::KP_Enter, false) if st.r.pending_selection.get().is_none() => {
                queue_active_copy(&st, true)
            }
            (K::Return | K::KP_Enter, false) => {}
            (K::Return | K::KP_Enter | K::c, true) => queue_active_copy(&st, false),
            (K::s, true) if cb => actions::save_current_as_secret_dialog(&st, win.upcast_ref()),
            (K::s, true) => queue_active_copy(&st, false),
            (K::p, true) if cb => report(&st, "Pin failed", actions::toggle_pin(&st)),
            (K::d, true) => report(&st, "Delete failed", actions::delete_current(&st)),
            (K::e, true) if !cb => actions::rename_current_secret_dialog(&st, win.upcast_ref()),
            (K::r, true) => report(&st, "Refresh failed", refresh::refresh_entries(&st)),
            (K::i, true) if cb => set_filter(&st, EntryFilter::Images),
            (K::l, true) if cb => set_filter(&st, EntryFilter::Links),
            (K::p | K::e | K::i | K::l, true) => {}
            _ => return gtk::glib::Propagation::Proceed,
        }
        gtk::glib::Propagation::Stop
    });
    w.add_controller(ctrl);
}

#[cfg(test)]
mod tests {
    use super::{SEARCH_DEBOUNCE, load_cancellable_list, run_list_batch, start_workers};
    use crate::components::SEARCH_ENTRY_DELAY_MS;
    use crate::state::{AppView, ListRequest, ListResults, WorkerRequest, WorkerResponse, WriteOp};
    use rsclip_core::{
        Database,
        models::{EntryFilter, NewEntry, SortMode},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    };
    use std::time::Duration;

    fn list_request(filter: EntryFilter) -> ListRequest {
        ListRequest {
            generation: 1,
            view: AppView::Clipboard,
            query: String::new(),
            filter,
            sort: SortMode::Default,
            row_limit: 120,
            requested_start: 0,
            selected_index: 0,
            preserve_scroll: false,
            known_total: None,
        }
    }

    #[test]
    fn list_worker_recovers_after_database_open_failure() {
        let root = std::env::temp_dir().join(format!(
            "rsclip-retry-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let parent = root.join("blocked");
        std::fs::write(&parent, b"not a directory").unwrap();
        let path = parent.join("history.sqlite");
        let ((tx, rx), (out, responses)) = (mpsc::channel(), mpsc::channel());
        let g = Arc::new(AtomicU64::new(1));
        let thread = std::thread::spawn(move || {
            let mut c = None;
            while let Ok(f) = rx.recv() {
                if !run_list_batch(&mut c, &path, f, &rx, &out, &g) {
                    break;
                }
            }
        });
        tx.send(WorkerRequest::List(list_request(EntryFilter::All)))
            .unwrap();
        assert!(matches!(
            responses.recv_timeout(Duration::from_secs(5)).unwrap(),
            WorkerResponse::List(_, Err(_))
        ));
        std::fs::remove_file(&parent).unwrap();
        std::fs::create_dir(&parent).unwrap();
        tx.send(WorkerRequest::List(list_request(EntryFilter::All)))
            .unwrap();
        assert!(matches!(
            responses.recv_timeout(Duration::from_secs(5)).unwrap(),
            WorkerResponse::List(_, Ok(ListResults::Clipboard(0, _, _)))
        ));
        drop(tx);
        thread.join().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn worker_applies_writes_before_following_list_request() {
        let path = std::env::temp_dir().join(format!(
            "rsclip-ui-worker-test-{}-{:?}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        let db = Database::open(&path).unwrap();
        let mut entry = NewEntry::new("worker-hash".into(), "text/plain".into(), "note".into());
        entry.text_content = Some("note".into());
        let id = db.upsert_entry(&entry).unwrap();
        drop(db);
        let workers = start_workers(path.clone()).unwrap();
        workers.list_generation.store(1, Ordering::Relaxed);
        workers
            .list_tx
            .send(WorkerRequest::Write(WriteOp::SetPinned {
                id,
                pinned: true,
            }))
            .unwrap();
        workers
            .list_tx
            .send(WorkerRequest::List(list_request(EntryFilter::Pinned)))
            .unwrap();
        match workers.rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WorkerResponse::List(_, res) => match res.unwrap() {
                ListResults::Clipboard(total, _, entries) => {
                    assert_eq!((total, entries[0].id, entries[0].pinned), (1, id, true))
                }
                _ => panic!("expected clipboard results"),
            },
            _ => panic!("expected list response"),
        }
        drop(workers.list_tx);
        for p in [
            &path,
            &path.with_extension("sqlite-shm"),
            &path.with_extension("sqlite-wal"),
        ] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn write_error_is_delivered_after_the_list_result() {
        let path = std::env::temp_dir().join(format!(
            "rsclip-ui-write-err-{}-{:?}.sqlite",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        drop(Database::open(&path).unwrap());
        let ((tx, rx), (out, responses)) = (mpsc::channel(), mpsc::channel());
        let g = Arc::new(AtomicU64::new(1));
        tx.send(WorkerRequest::Write(WriteOp::SaveSecret {
            entry_id: 404,
            alias: "gone".into(),
        }))
        .unwrap();
        tx.send(WorkerRequest::List(list_request(EntryFilter::All)))
            .unwrap();
        let mut conn = None;
        let first = rx.recv().unwrap();
        assert!(run_list_batch(&mut conn, &path, first, &rx, &out, &g));
        assert!(matches!(
            responses.try_recv().unwrap(),
            WorkerResponse::List(_, Ok(_))
        ));
        assert!(matches!(
            responses.try_recv().unwrap(),
            WorkerResponse::WriteError(_)
        ));
        for p in [
            &path,
            &path.with_extension("sqlite-shm"),
            &path.with_extension("sqlite-wal"),
        ] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn superseded_scan_stops_early_and_leaves_following_writes_and_reads_usable() {
        let path =
            std::env::temp_dir().join(format!("rsclip-cancel-{}.sqlite", std::process::id()));
        let db = Database::open(&path).unwrap();
        db.transaction(|db| {
            for i in 0..500 {
                let mut e =
                    NewEntry::new(format!("cancel-{i}"), "text/plain".into(), "note".into());
                e.text_content = Some("note".into());
                db.upsert_entry(&e)?;
            }
            Ok(())
        })
        .unwrap();
        let (started_tx, started_rx) = mpsc::channel();
        let announced = std::sync::atomic::AtomicBool::new(false);
        db.connection()
            .create_scalar_function(
                "like",
                2,
                rusqlite::functions::FunctionFlags::SQLITE_UTF8,
                move |_| {
                    if !announced.swap(true, Ordering::Relaxed) {
                        started_tx.send(()).unwrap();
                    }
                    std::thread::sleep(Duration::from_millis(1));
                    Ok(false)
                },
            )
            .unwrap();
        let generation = Arc::new(AtomicU64::new(1));
        let cancel = Arc::clone(&generation);
        let cancel_thread = std::thread::spawn(move || {
            started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            cancel.store(2, Ordering::Relaxed);
        });
        let mut request = list_request(EntryFilter::All);
        request.query = "zz".into();
        let started = std::time::Instant::now();
        let result = load_cancellable_list(&db, &request, &generation);
        let elapsed = started.elapsed();
        cancel_thread.join().unwrap();
        let err = result.err().expect("obsolete scan should be interrupted");
        assert_eq!(
            err.downcast_ref::<rusqlite::Error>()
                .and_then(rusqlite::Error::sqlite_error_code),
            Some(rusqlite::ErrorCode::OperationInterrupted)
        );
        assert!(
            elapsed < Duration::from_millis(750),
            "cancelled scan took {elapsed:?}"
        );
        let id: i64 = db
            .connection()
            .query_row("SELECT min(id) FROM entries", [], |r| r.get(0))
            .unwrap();
        db.set_pinned(id, true).unwrap();
        let sum: i64 = db.connection().query_row("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<10000) SELECT sum(x) FROM n", [], |r| r.get(0)).unwrap();
        assert_eq!(sum, 50_005_000);
        request.generation = 2;
        request.query.clear();
        request.filter = EntryFilter::Pinned;
        match load_cancellable_list(&db, &request, &generation).unwrap() {
            ListResults::Clipboard(total, _, entries) => {
                assert_eq!((total, entries[0].id), (1, id))
            }
            _ => panic!("expected clipboard results"),
        }
        drop(db);
        for p in [
            &path,
            &path.with_extension("sqlite-wal"),
            &path.with_extension("sqlite-shm"),
        ] {
            let _ = std::fs::remove_file(p);
        }
    }

    #[test]
    fn perf_search_input_latency_budget() {
        assert!(
            Duration::from_millis(SEARCH_ENTRY_DELAY_MS.into()) + SEARCH_DEBOUNCE
                <= Duration::from_millis(16)
        );
    }
}
