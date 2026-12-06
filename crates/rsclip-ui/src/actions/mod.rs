pub(crate) mod refresh;

use std::rc::Rc;

use anyhow::{Context, Result};
use gtk4::prelude::*;
use rsclip_core::secrets::{default_secret_alias, summary_may_hold_secret};

use crate::actions::refresh::{current_selected_index, refresh_entries_at_index};
use crate::dialogs::prompt_secret_alias;
use crate::events::queue_write;
use crate::state::{AfterCopy, AppState, AppView, CopySource, WriteOp};

macro_rules! fns {
    ($( $vis:vis $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( $vis fn $f($($a: $t),*) -> $r { $b } )*
    };
}

fns!(
    pub(crate) set_footer(s: &Rc<AppState>, text: &str) -> () => s.footer.set_text(text);
    pub(crate) update_mode_controls(s: &Rc<AppState>) -> () => {
        let cb = s.is_cb();
        s.filter_select.set_sensitive(cb);
        s.history_button.remove_css_class("active-mode");
        s.secrets_button.remove_css_class("active-mode");
        (if cb { &s.history_button } else { &s.secrets_button }).add_css_class("active-mode");
    };
    pub(crate) save_current_as_secret_dialog(s: &Rc<AppState>, parent: &gtk4::Window) -> () => {
        let Some(e) = s.current_entry() else { return set_footer(s, "No selected entry to save") };
        if !summary_may_hold_secret(&e) { return set_footer(s, "Only text-like entries can be saved as secrets"); }
        let id = e.id;
        prompt_secret_alias(s, parent, "Save Secret", &default_secret_alias(&e), move |st, alias| {
            queue_write(st, WriteOp::SaveSecret { entry_id: id, alias })?;
            crate::events::switch_view(st, AppView::Secrets, true)?;
            set_footer(st, "Saved secret");
            Ok(())
        });
    };
    pub(crate) rename_current_secret_dialog(s: &Rc<AppState>, parent: &gtk4::Window) -> () => {
        let Some(sec) = s.current_secret() else { return set_footer(s, "No selected secret to rename") };
        let id = sec.id;
        prompt_secret_alias(s, parent, "Rename Secret", &sec.alias, move |st, alias| {
            queue_write(st, WriteOp::RenameSecret { id, alias })?;
            refresh_entries_at_index(st, current_selected_index(st))?;
            set_footer(st, "Renamed secret");
            Ok(())
        });
    };
    pub(crate) toggle_pin(s: &Rc<AppState>) -> Result<()> => {
        let e = s.current_entry().context("no selected entry")?;
        queue_write(s, WriteOp::SetPinned { id: e.id, pinned: !e.pinned })?;
        refresh_entries_at_index(s, current_selected_index(s))
    };
    pub(crate) delete_current(s: &Rc<AppState>) -> Result<()> => {
        let prev = current_selected_index(s);
        if s.is_cb() {
            queue_write(s, WriteOp::DeleteEntry(s.current_entry().context("no selected entry")?.id))?;
            return refresh_entries_at_index(s, prev);
        }
        let sec = s.current_secret().context("no selected secret")?;
        queue_write(s, WriteOp::DeleteSecret(sec.id))?;
        if sec.source_entry_id.is_some() { crate::events::switch_view(s, AppView::Clipboard, true) } else { refresh_entries_at_index(s, prev) }
    };
);

pub(crate) mod clipboard {
    use super::*;
    use rsclip_core::models::SecretEntry;

    fns!(
        pub(crate) queue_copy(s: &Rc<AppState>, source: CopySource, then: AfterCopy) -> Result<()> => {
            let serial = s.next_serial();
            s.w.copy_tx.send((source, then, serial)).map_err(|_| anyhow::anyhow!("copy worker stopped"))?;
            s.pending_copies.set(s.pending_copies.get() + 1);
            Ok(())
        };
        pub(crate) queue_entry_copy(s: &Rc<AppState>, id: i64, then: AfterCopy) -> Result<()> => queue_copy(s, CopySource::Entry(id), then);
        pub(crate) queue_secret_copy(s: &Rc<AppState>, sec: &SecretEntry, then: AfterCopy) -> Result<()> => queue_copy(s, CopySource::Secret { id: sec.id, value: sec.value.clone() }, then);
        pub(crate) finish_copy(s: &Rc<AppState>, touch: Option<WriteOp>, then: AfterCopy, serial: u64, res: Result<(), String>) -> () => {
            s.pending_copies.set(s.pending_copies.get().saturating_sub(1));
            if res.is_ok() && let Some(t) = touch { crate::events::report(s, "Update failed", queue_write(s, t)); }
            if serial != s.r.clipboard_serial.get() { return; }
            if let Err(e) = res {
                let p = match then { AfterCopy::Paste | AfterCopy::PasteNow => "Paste failed", AfterCopy::Hide => "Copy failed", AfterCopy::Report(_, failed) => failed };
                return set_footer(s, &format!("{p}: {e}"));
            }
            let win = s.list.root().and_then(|r| r.downcast::<gtk4::ApplicationWindow>().ok());
            match (then, win) {
                (AfterCopy::Report(done, _), _) => set_footer(s, done),
                (AfterCopy::Paste, Some(w)) => crate::window::close_overlay_and_paste(s, &w, false),
                (AfterCopy::PasteNow, Some(w)) => crate::window::close_overlay_and_paste(s, &w, true),
                (AfterCopy::Hide, Some(w)) => crate::window::hide_overlay(s, &w),
                _ => {}
            }
        };
    );
}

pub(crate) mod ocr {
    use super::*;
    use rsclip_core::{Database, EntryData, ocr::run_tesseract_with_options};

    pub(crate) fn run_ocr_for_entry(s: &Rc<AppState>, id: i64) -> Result<()> {
        anyhow::ensure!(s.ocr_enabled.get(), "OCR is disabled in config");
        let (db_path, cmd) = (s.db_path.clone(), s.ocr_command.borrow().clone());
        let (lang, timeout) = {
            let c = &s.r.config.borrow().ocr;
            (c.default_language.clone(), c.timeout_seconds)
        };
        set_footer(s, "Running OCR...");
        s.ocr_button.set_sensitive(false);
        let st = Rc::clone(s);
        gtk4::glib::spawn_future_local(async move {
            let job = move || {
                let db = Database::open(&db_path)?;
                let e = db.get_entry(id)?.context("OCR entry no longer exists")?;
                let EntryData::Image { file_path, .. } = &e.data else {
                    anyhow::bail!("entry is not an image")
                };
                let text = run_tesseract_with_options(file_path, &lang, &cmd, timeout)?;
                db.save_ocr_result(id, &lang, &text)?;
                Ok(text)
            };
            match gio::spawn_blocking(job)
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("OCR worker panicked")))
            {
                Ok(text) => {
                    let cur = st
                        .entries
                        .borrow_mut()
                        .iter_mut()
                        .find(|e| e.id == id)
                        .map(|slot| {
                            if let EntryData::Image { ocr_text, .. } = &mut slot.data {
                                *ocr_text = Some(text);
                            }
                            slot.clone()
                        });
                    if let Some(e) = cur
                        && st.currently_previewed_entry_id.get() == Some(id)
                    {
                        crate::state::invalidate_preview_cache(&st);
                        crate::components::preview::render_preview(&st, &e);
                    }
                    set_footer(&st, "OCR complete");
                }
                Err(e) => {
                    set_footer(&st, &format!("OCR failed: {e:#}"));
                    if st.currently_previewed_entry_id.get() == Some(id) {
                        st.ocr_button.set_sensitive(true);
                    }
                }
            }
        });
        Ok(())
    }
}

pub(crate) mod selection {
    use super::*;
    use crate::actions::refresh::ensure_row_rendered;
    use crate::components::preview::{render_preview, render_secret_preview};
    use std::cell::{Cell, RefCell};

    thread_local! {
        static PENDING_PREVIEW: Cell<bool> = const { Cell::new(false) };
        static MARKED_ROW: RefCell<Option<gtk4::glib::WeakRef<gtk4::ListBoxRow>>> = const { RefCell::new(None) };
    }

    fns!(
        pub(crate) next_selection_index(cur: Option<usize>, delta: i32, count: usize) -> Option<usize> => {
            if count == 0 { return None; }
            match cur { Some(i) => { let n = i.saturating_add_signed(delta as isize).min(count - 1); (n != i).then_some(n) } None => Some(if delta >= 0 { 0 } else { count - 1 }) }
        };
        pub(crate) move_selection(s: &Rc<AppState>, delta: i32) -> () => {
            let (_, _, count, sel) = s.active_meta();
            let Some(next) = next_selection_index(s.r.pending_selection.get().or(sel), delta, count) else { return };
            s.r.pending_selection.set(Some(next));
            if let Some(row) = s.row_index(next).and_then(|i| s.list.row_at_index(i)) {
                s.r.pending_selection.set(None);
                s.list.select_row(Some(&row));
                scroll_row_into_view(s, &row);
            } else {
                crate::events::report(s, "Selection failed", ensure_row_rendered(s, next));
            }
        };
        pub(crate) schedule_preview_for_current_selection(s: &Rc<AppState>) -> () => {
            if PENDING_PREVIEW.with(|f| f.replace(true)) { return; }
            let st = Rc::clone(s);
            gtk4::glib::idle_add_local_once(move || {
                PENDING_PREVIEW.with(|f| f.set(false));
                if st.r.virtual_list_update.get() { return; }
                if st.is_cb() { if let Some(e) = st.current_entry() { render_preview(&st, &e); } }
                else if let Some(sec) = st.current_secret() { render_secret_preview(&st, &sec); }
            });
        };
        pub(crate) mark_selected_row(selected: Option<&gtk4::ListBoxRow>) -> () => {
            MARKED_ROW.with(|m| {
                let mut m = m.borrow_mut();
                if let Some(prev) = m.take().and_then(|r| r.upgrade()) { prev.remove_css_class("selected-entry"); }
                if let Some(row) = selected { row.add_css_class("selected-entry"); *m = Some(row.downgrade()); }
            });
        };
        pub(crate) scroll_row_into_view(s: &Rc<AppState>, row: &gtk4::ListBoxRow) -> () => {
            let Some(b) = row.compute_bounds(&s.list) else { return };
            let (adj, top, bot) = (&s.list_adjustment, f64::from(b.y()), f64::from(b.y() + b.height()));
            let (val, page) = (adj.value(), adj.page_size());
            let target = if top < val { top } else if bot > val + page { bot - page } else { return };
            let clamped = target.clamp(adj.lower(), (adj.upper() - page).max(adj.lower()));
            if (clamped - val).abs() >= 1.0 { adj.set_value(clamped); }
        };
    );

    #[cfg(test)]
    mod tests {
        use super::next_selection_index;

        #[test]
        fn selection_navigation_bounds_and_overflow_safety() {
            assert_eq!(next_selection_index(Some(9), 1, 10), None);
            assert_eq!(next_selection_index(Some(0), -1, 10), None);
            assert_eq!(next_selection_index(Some(5), 1, 10), Some(6));
            assert_eq!(next_selection_index(Some(5), -1, 10), Some(4));
            assert_eq!(next_selection_index(None, 1, 10), Some(0));
            assert_eq!(next_selection_index(None, -1, 10), Some(9));
            assert_eq!(next_selection_index(None, 1, 0), None);
            assert_eq!(
                next_selection_index(Some(usize::MAX - 5), i32::MAX, usize::MAX),
                Some(usize::MAX - 1)
            );
            assert_eq!(next_selection_index(Some(10), i32::MIN, 100), Some(0));
        }
    }
}
