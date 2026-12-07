use std::{rc::Rc, sync::atomic::Ordering};

use anyhow::Result;
use gtk4::prelude::*;
use rsclip_core::models::EntryData;

use crate::actions::{selection::schedule_preview_for_current_selection, set_footer};
use crate::components::{
    CLIPBOARD_HINTS, SECRETS_HINTS, list, muted_label, preview::clear_preview_state, ui,
};
use crate::state::{AppState, ListRequest, ListResults, RowKey};

const ROW_H: f64 = 48.0;
const MIN_VIS: usize = 20;
const PAD: usize = 50;
const EDGE: usize = 15;

macro_rules! fns {
    ($( $vis:vis $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( $vis fn $f($($a: $t),*) -> $r { $b } )*
    };
}

fns!(
    pub(crate) refresh_entries(s: &Rc<AppState>) -> Result<()> => { s.r.pending_selection.set(None); queue_window(s, s.next_list_gen(), 0, 0, false, None) };
    pub(crate) refresh_entries_at_index(s: &Rc<AppState>, t: usize) -> Result<()> => { s.r.pending_selection.set(None); queue_window(s, s.next_list_gen(), t.saturating_sub(PAD), t, true, None) };
    pub(crate) current_selected_index(s: &Rc<AppState>) -> usize => s.active_meta().3.unwrap_or_else(|| (s.list_adjustment.value() / ROW_H).floor().max(0.0) as usize);
    pub(crate) rerender_current_list(s: &Rc<AppState>) -> () => { s.row_cache.borrow_mut().clear(); s.rendered_rows.borrow_mut().clear(); render_active_window(s, Some(current_selected_index(s)), true); };
    pub(crate) ensure_row_rendered(s: &Rc<AppState>, idx: usize) -> Result<()> => { let (st, len, total, _) = s.active_meta(); if idx >= st && idx < st.saturating_add(len) { return Ok(()); } queue_window(s, s.w.list_generation.load(Ordering::Relaxed), idx.saturating_sub(PAD), idx, true, Some(total)) };
    pub(crate) queue_window(s: &Rc<AppState>, g: u64, req_st: usize, sel: usize, keep: bool, known: Option<usize>) -> Result<()> => { let (st, mut lim) = fetch_window(req_st, s.active_meta().2, vis_count(s)); if !keep && st == 0 && sel == 0 { lim = search_window_row_count(s); } crate::events::queue_list(s, s.list_req(g, st, lim, sel, keep, known)) };
    pub(crate) search_window_row_count(s: &Rc<AppState>) -> usize => vis_count(s).saturating_add(20);
    vis_count(s: &Rc<AppState>) -> usize => { let p = s.list_adjustment.page_size(); if p <= 0.0 { MIN_VIS } else { ((p / ROW_H).ceil() as usize).saturating_add(1).max(MIN_VIS) } };
    pub(crate) fetch_window(req: usize, total: usize, vis: usize) -> (usize, usize) => { let lim = vis.saturating_add(PAD * 2); (if total == 0 { req } else { req.min(total.saturating_sub(lim.min(total))) }, lim) };
    spacer_h(rows: usize) -> i32 => (rows as f64 * ROW_H).round().clamp(0.0, i32::MAX as f64) as i32;
    pub(crate) clamp_window_index(start: usize, len: usize, total: usize, sel: Option<usize>) -> Option<usize> => { if total == 0 || len == 0 { return None; } let last = total - 1; let (lo, hi) = (start.min(last), start.saturating_add(len).saturating_sub(1).min(last)); let (lo, hi) = if lo <= hi { (lo, hi) } else { (last, last) }; Some(sel.unwrap_or(lo).min(last).clamp(lo, hi)) };
    pub(crate) scroll_reload_start(first: usize, vis: usize, st: usize, len: usize, tot: usize) -> Option<usize> => { let end = st.saturating_add(len); let near = (first < st.saturating_add(EDGE) && st > 0) || (first.saturating_add(vis).saturating_add(EDGE) > end && end < tot); if len != 0 && !near { return None; } let win = vis.saturating_add(PAD * 2).min(tot); let next = first.saturating_sub(PAD).min(tot.saturating_sub(win)); (next != st || len < win.min(tot.saturating_sub(st))).then_some(next) };
);

pub(crate) fn reset_list_position(s: &Rc<AppState>) -> bool {
    s.list_adjustment.set_value(s.list_adjustment.lower());
    let (start, len, total, _) = s.active_meta();
    if total > 0 && (start > 0 || len == 0) {
        s.r.pending_selection.set(Some(0));
        return true;
    }
    s.r.pending_selection.set(None);
    if total > 0
        && let Some(row) = s.row_index(0).and_then(|i| s.list.row_at_index(i))
    {
        s.list.select_row(Some(&row));
        schedule_preview_for_current_selection(s);
    }
    false
}

pub(crate) fn rerender_link_rows(s: &Rc<AppState>) {
    s.row_cache.borrow_mut().clear();
    if !s.is_cb() {
        return;
    }
    let (entries, start) = (s.entries.borrow(), s.r.entries_start.get());
    for (i, e) in entries.iter().enumerate() {
        if matches!(e.data, EntryData::Link { .. })
            && let Some(row) = s.row_index(start + i).and_then(|r| s.list.row_at_index(r))
        {
            let fresh = list::entry_row(e, &s.favicon_icon_dir);
            let child = fresh.child();
            fresh.set_child(None::<&gtk4::Widget>);
            row.set_child(child.as_ref());
        }
    }
}

pub(crate) fn refresh_window_for_scroll(s: &Rc<AppState>) -> Result<()> {
    let (st, len, total, sel) = s.active_meta();
    if s.r.virtual_list_update.get() || total == 0 {
        return Ok(());
    }
    let first = ((s.list_adjustment.value() / ROW_H).floor().max(0.0) as usize).min(total - 1);
    let vis = vis_count(s);
    let Some(start) = scroll_reload_start(first, vis, st, len, total) else {
        return Ok(());
    };
    let end = start.saturating_add(vis.saturating_add(PAD * 2).min(total));
    let target = sel.filter(|i| *i >= start && *i < end).unwrap_or(first);
    queue_window(
        s,
        s.w.list_generation.load(Ordering::Relaxed),
        start,
        target,
        true,
        Some(total),
    )
}

pub(crate) fn apply_window_results(s: &Rc<AppState>, req: &ListRequest, res: ListResults) {
    let live = s.r.pending_selection.take().or_else(|| s.active_meta().3);
    s.entries.borrow_mut().clear();
    s.secrets.borrow_mut().clear();
    for c in [
        &s.r.entries_start,
        &s.r.secrets_start,
        &s.entries_total,
        &s.secrets_total,
    ] {
        c.set(0);
    }
    let (start, len) = match res {
        ListResults::Clipboard(tot, st, v) => {
            let n = v.len();
            *s.entries.borrow_mut() = v;
            s.r.entries_start.set(st);
            s.entries_total.set(tot);
            (st, n)
        }
        ListResults::Secrets(tot, st, v) => {
            let n = v.len();
            *s.secrets.borrow_mut() = v;
            s.r.secrets_start.set(st);
            s.secrets_total.set(tot);
            (st, n)
        }
    };
    let sel = live
        .filter(|i| *i >= start && *i < start.saturating_add(len))
        .or(Some(req.selected_index));
    render_active_window(s, sel, req.preserve_scroll);
}

fn render_active_window(s: &Rc<AppState>, selected: Option<usize>, preserve: bool) {
    let (scroll, cb) = (s.list_adjustment.value(), s.is_cb());
    s.r.virtual_list_update.set(true);
    let (start, len, total, _) = s.active_meta();
    if cb {
        let e = s.entries.borrow();
        render_rows(
            s,
            start,
            total,
            e.iter().map(RowKey::entry).collect(),
            |i| list::entry_row(&e[i], &s.favicon_icon_dir),
        );
    } else {
        let v = s.secrets.borrow();
        render_rows(
            s,
            start,
            total,
            v.iter().map(RowKey::secret).collect(),
            |i| list::secret_row(&v[i]),
        );
    }
    let clamped = clamp_window_index(start, len, total, selected);
    let row = clamped
        .filter(|_| total > 0)
        .and_then(|i| s.row_index(i))
        .and_then(|i| s.list.row_at_index(i));
    if let Some(row) = row {
        s.list.select_row(Some(&row));
        schedule_preview_for_current_selection(s);
    } else {
        clear_preview_state(s);
        if total == 0 {
            s.preview.append(&muted_label(if cb {
                "No clipboard entries yet"
            } else {
                "No secrets saved yet"
            }));
        }
    }
    s.count_label.set_text(&format!(
        "{} {total}",
        if cb { "Entries" } else { "Secrets" }
    ));
    let hints = if !s.r.config.borrow().ui.show_footer_hints {
        ""
    } else if cb {
        CLIPBOARD_HINTS
    } else {
        SECRETS_HINTS
    };
    set_footer(s, hints);
    restore_scroll_position(s, scroll, clamped, preserve);
    s.r.virtual_list_update.set(false);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct RowShift(
    pub(crate) usize,
    pub(crate) usize,
    pub(crate) usize,
    pub(crate) usize,
);

pub(crate) fn plan_row_shift(old: &[RowKey], new: &[RowKey]) -> Option<RowShift> {
    let (fo, fn_) = (old.first()?, new.first()?);
    if let Some(skip) = old.iter().position(|k| k == fn_) {
        let ov = (old.len() - skip).min(new.len());
        return (old[skip..skip + ov] == new[..ov]).then_some(RowShift(
            skip,
            old.len() - skip - ov,
            0,
            new.len() - ov,
        ));
    }
    let skip = new.iter().position(|k| k == fo)?;
    let ov = old.len().min(new.len() - skip);
    (new[skip..skip + ov] == old[..ov]).then_some(RowShift(
        0,
        old.len() - ov,
        skip,
        new.len() - skip - ov,
    ))
}

fn render_rows(
    s: &Rc<AppState>,
    start: usize,
    total: usize,
    keys: Vec<RowKey>,
    make: impl Fn(usize) -> gtk4::ListBoxRow,
) {
    let cached = |i: usize| {
        let (key, mut cache) = (keys[i].clone(), s.row_cache.borrow_mut());
        let pos = cache.iter().position(|(k, _)| *k == key);
        let row = pos
            .and_then(|p| cache.remove(p))
            .map_or_else(|| make(i), |(_, r)| r);
        row.unset_state_flags(gtk4::StateFlags::SELECTED);
        row.remove_css_class("selected-entry");
        cache.push_back((key, row.clone()));
        if cache.len() > 128 {
            cache.pop_front();
        }
        row
    };
    let (list, old) = (&s.list, s.rendered_rows.replace(Vec::new()));
    for c in [list.first_child(), list.last_child()]
        .into_iter()
        .flatten()
    {
        if c.has_css_class("virtual-spacer-row") {
            list.remove(&c);
        }
    }
    let existing = std::iter::successors(list.first_child(), |w| w.next_sibling()).count();
    if let Some(RowShift(df, db, af, ab)) =
        plan_row_shift(&old, &keys).filter(|_| existing == old.len())
    {
        for _ in 0..df {
            if let Some(c) = list.first_child() {
                list.remove(&c);
            }
        }
        for _ in 0..db {
            if let Some(c) = list.last_child() {
                list.remove(&c);
            }
        }
        for i in (0..af).rev() {
            list.prepend(&cached(i));
        }
        for i in keys.len() - ab..keys.len() {
            list.append(&cached(i));
        }
    } else {
        list.unselect_all();
        crate::components::clear_list(list);
        for i in 0..keys.len() {
            list.append(&cached(i));
        }
    }
    let spacer = |rows: usize| {
        let sp = ui!(gtk4::Box::new(gtk4::Orientation::Vertical, 0) => set_height_request(spacer_h(rows)));
        ui!(gtk4::ListBoxRow::new() => add_css_class("virtual-spacer-row"), set_selectable(false), set_activatable(false), set_can_target(false), set_focusable(false), set_child(Some(&sp)))
    };
    if start > 0 {
        list.prepend(&spacer(start));
    }
    let rem = total.saturating_sub(start.saturating_add(keys.len()));
    if rem > 0 {
        list.append(&spacer(rem));
    }
    *s.rendered_rows.borrow_mut() = keys;
}

fn restore_scroll_position(s: &Rc<AppState>, scroll: f64, selected: Option<usize>, preserve: bool) {
    if !preserve {
        return s.list_adjustment.set_value(0.0);
    }
    let ((start, len, total, _), page) = (s.active_meta(), s.list_adjustment.page_size());
    let tail = total.saturating_sub(start.saturating_add(len));
    let content = f64::from(spacer_h(start)) + len as f64 * ROW_H + f64::from(spacer_h(tail));
    let max_val = (s.list_adjustment.upper().max(content) - page).max(0.0);
    let target = selected.map_or(scroll, |idx| {
        let top = f64::from(spacer_h(start)) + idx.saturating_sub(start) as f64 * ROW_H;
        if top < scroll {
            top
        } else if top + ROW_H > scroll + page {
            (top + ROW_H - page).max(0.0)
        } else {
            scroll
        }
    });
    s.list_adjustment.set_value(target.clamp(0.0, max_val));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(ids: impl IntoIterator<Item = i64>) -> Vec<RowKey> {
        ids.into_iter().map(RowKey::for_test).collect()
    }
    fn apply(old: &[RowKey], new: &[RowKey], RowShift(df, db, af, ab): RowShift) -> Vec<RowKey> {
        let mut r = old[df..old.len() - db].to_vec();
        for i in (0..af).rev() {
            r.insert(0, new[i].clone());
        }
        r.extend_from_slice(&new[new.len() - ab..]);
        r
    }

    #[test]
    fn row_shift_window_and_selection_invariants() {
        for (o, n) in [
            (keys(0..120), keys(35..155)),
            (keys(35..155), keys(0..120)),
            (keys(0..120), keys(0..120)),
            (keys(0..120), keys(60..100)),
            (keys(0..40), keys(0..120)),
            (keys(0..120), keys(119..239)),
        ] {
            assert_eq!(apply(&o, &n, plan_row_shift(&o, &n).unwrap()), n);
        }
        assert_eq!(plan_row_shift(&keys(0..120), &keys(500..620)), None);
        for vis in [20, 27, 45] {
            for total in [1, 19, 40, 120, 500, 5_368] {
                for target in (0..total).step_by((total / 30).max(1)) {
                    let (st, lim) = fetch_window(target.saturating_sub(PAD), total, vis);
                    assert!(st <= target && target < st + lim.min(total - st));
                }
            }
        }
        assert_eq!(clamp_window_index(100, 60, 1000, Some(999)), Some(159));
        assert_eq!(
            clamp_window_index(usize::MAX, 10, usize::MAX, Some(usize::MAX)),
            Some(usize::MAX - 1)
        );
        assert_eq!(clamp_window_index(0, 0, 0, Some(0)), None);
        assert!(
            scroll_reload_start(85, 20, 0, 120, 5000).is_none()
                && scroll_reload_start(86, 20, 0, 120, 5000).is_some()
        );
    }

    #[test]
    fn perf_key_repeat_through_history_builds_each_row_about_once() {
        let total: usize = 5_000;
        for vis in [20, 45] {
            for down in [true, false] {
                let first = if down { 0 } else { total - 1 };
                let (mut ws, lim) = fetch_window(first.saturating_sub(PAD), total, vis);
                let mut win = keys(ws as i64..(ws + lim.min(total - ws)) as i64);
                let (mut built, mut reloads) = (win.len(), 0);
                let it: Box<dyn Iterator<Item = usize>> = if down {
                    Box::new(0..total)
                } else {
                    Box::new((0..total).rev())
                };
                for sel in it {
                    let reload = if ws <= sel && sel < ws + win.len() {
                        scroll_reload_start(
                            if down {
                                (sel + 1).saturating_sub(vis)
                            } else {
                                sel
                            },
                            vis,
                            ws,
                            win.len(),
                            total,
                        )
                    } else {
                        Some(sel.saturating_sub(PAD))
                    };
                    if let Some(req) = reload {
                        let (s, l) = fetch_window(req, total, vis);
                        let new = keys(s as i64..(s + l.min(total - s)) as i64);
                        let sh = plan_row_shift(&win, &new).unwrap();
                        built += sh.2 + sh.3;
                        reloads += 1;
                        ws = s;
                        win = new;
                    }
                    assert!(ws <= sel && sel < ws + win.len());
                }
                assert!(
                    built <= total + vis.saturating_add(PAD * 2).min(total)
                        && reloads <= total / 25
                );
            }
        }
    }
}
