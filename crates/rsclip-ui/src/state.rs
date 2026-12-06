use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use anyhow::Context;
use gtk4::{self as gtk, prelude::*};
use rsclip_core::format::{RelativeAge, relative_age};
use rsclip_core::models::{ClipboardEntry, EntryData, EntryFilter, SecretEntry, SortMode};
use rsclip_core::syntax::CodeLanguage;
use rsclip_core::{AppConfig, Database};

macro_rules! crate_struct {
    ($(#[$m:meta])* $name:ident; $( $f:ident : $t:ty );* $(;)?) => {
        $(#[$m])* pub(crate) struct $name { $( pub(crate) $f: $t, )* }
    };
}
pub(crate) use crate_struct;

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub(crate) enum AppView {
    #[default]
    Clipboard,
    Secrets,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct RowKey(i64, i64, RelativeAge, u16, Option<CodeLanguage>, String);
impl RowKey {
    pub(crate) fn entry(e: &ClipboardEntry) -> Self {
        let ocr = matches!(&e.data, EntryData::Image { ocr_text: Some(t), .. } if !t.is_empty());
        let bits = u16::from(e.pinned) | (u16::from(e.kind as u8) << 1) | (u16::from(ocr) << 5);
        Self(
            e.id,
            e.updated_at,
            relative_age(e.updated_at),
            bits,
            e.code_lang,
            e.title.clone(),
        )
    }
    pub(crate) fn secret(s: &SecretEntry) -> Self {
        Self(
            s.id,
            s.updated_at,
            relative_age(s.updated_at),
            1 << 6,
            None,
            s.alias.clone(),
        )
    }
    #[cfg(test)]
    pub(crate) fn for_test(id: i64) -> Self {
        Self(id, 0, RelativeAge::Now, 0, None, String::new())
    }
}

crate_struct!(ListRequest;
    generation: u64; view: AppView; query: String; filter: EntryFilter; sort: SortMode;
    row_limit: usize; requested_start: usize; selected_index: usize; preserve_scroll: bool;
    known_total: Option<usize>);
pub(crate) enum ListResults {
    Clipboard(usize, usize, Vec<ClipboardEntry>),
    Secrets(usize, usize, Vec<SecretEntry>),
}
pub(crate) enum WriteOp {
    SetPinned { id: i64, pinned: bool },
    DeleteEntry(i64),
    DeleteSecret(i64),
    SaveSecret { entry_id: i64, alias: String },
    RenameSecret { id: i64, alias: String },
    TouchEntry(i64),
    TouchSecret(i64),
}
impl WriteOp {
    pub(crate) fn apply(&self, db: &Database) -> anyhow::Result<()> {
        match self {
            Self::SetPinned { id, pinned } => db.set_pinned(*id, *pinned),
            Self::DeleteEntry(id) => db.delete_entry(*id),
            Self::DeleteSecret(id) => db.delete_secret(*id),
            Self::SaveSecret { entry_id, alias } => {
                let e = db.get_entry(*entry_id)?.context("entry no longer exists")?;
                let v = rsclip_core::secrets::secret_value_from_entry(&e)
                    .context("only text-like entries can be saved as secrets")?;
                db.transaction(|db| {
                    db.save_secret(Some(*entry_id), alias, &v)?;
                    db.delete_entry(*entry_id)
                })
            }
            Self::RenameSecret { id, alias } => db.rename_secret(*id, alias),
            Self::TouchEntry(id) => db.touch_used(*id),
            Self::TouchSecret(id) => db.touch_secret_used(*id),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AfterCopy {
    #[allow(dead_code)]
    Paste,
    PasteNow,
    #[allow(dead_code)]
    Hide,
    Report(&'static str, &'static str),
}
impl AfterCopy {
    pub(crate) const REPORT_ENTRY: Self = Self::Report("Copied selected entry", "Copy failed");
    pub(crate) const REPORT_SECRET: Self = Self::Report("Copied secret", "Copy failed");
}

pub(crate) enum CopySource {
    Entry(i64),
    Secret { id: i64, value: String },
    Text(String),
}
impl CopySource {
    pub(crate) fn touch(&self) -> Option<WriteOp> {
        match self {
            Self::Entry(id) => Some(WriteOp::TouchEntry(*id)),
            Self::Secret { id, .. } => Some(WriteOp::TouchSecret(*id)),
            Self::Text(_) => None,
        }
    }
}

pub(crate) enum WorkerRequest {
    Write(WriteOp),
    List(ListRequest),
}
pub(crate) type CopyRequest = (CopySource, AfterCopy, u64);
crate_struct!(PreviewRequest; entry: ClipboardEntry; generation: u64);
crate_struct!(PreviewResponse; request: PreviewRequest; load: Result<Option<crate::components::preview::PreviewLoad>, String>);
pub(crate) enum WorkerResponse {
    List(ListRequest, Result<ListResults, String>),
    Copy(Option<WriteOp>, AfterCopy, u64, Result<(), String>),
    Preview(PreviewResponse),
    WriteError(String),
}
crate_struct!(CodePreview; scroller: gtk::ScrolledWindow; buffer: sourceview5::Buffer);
crate_struct!(PreviewChannels; text: gtk::ScrolledWindow; text_buffer: gtk::TextBuffer; code: OnceCell<CodePreview>);

crate_struct!(#[derive(Default)] Runtime;
    config: RefCell<AppConfig>; entries_start: Cell<usize>; secrets_start: Cell<usize>;
    pending_selection: Cell<Option<usize>>; virtual_list_update: Cell<bool>;
    overlay_generation: Cell<u64>; clipboard_serial: Cell<u64>; prompt_active: Cell<bool>;
    active_dialog: RefCell<Option<(gtk::Overlay, gtk::Box, gtk::Box)>>;
    cur_secret_id: Cell<Option<i64>>; sort: Cell<SortMode>; view: Cell<AppView>);

macro_rules! app_state {
    (init { $( $f:ident : $t:ty );* $(;)? } def { $( $df:ident : $dt:ty );* $(;)? }) => {
        pub(crate) struct AppState { $( pub(crate) $f: $t, )* $( pub(crate) $df: $dt, )* }
        impl AppState {
            #[allow(clippy::too_many_arguments)]
            pub(crate) fn new($( $f: $t ),*) -> Self { Self { $( $f, )* $( $df: Default::default(), )* } }
        }
    };
}
app_state!(
    init {
        db_path: PathBuf; favicon_icon_dir: PathBuf; w: crate::events::Workers; r: Runtime;
        filter: RefCell<EntryFilter>; search_entry: gtk::SearchEntry; filter_select: gtk::DropDown;
        history_button: gtk::Button; secrets_button: gtk::Button; count_label: gtk::Label;
        paned: gtk::Paned; list: gtk::ListBox; list_adjustment: gtk::Adjustment;
        preview_shell: gtk::Box; preview: gtk::Box; details: gtk::Box; channels: PreviewChannels;
        footer: gtk::Label; ocr_button: gtk::Button;
    }
    def {
        auto_paste: Cell<bool>; paste_delay_ms: Cell<u64>; paste_method: RefCell<String>;
        ocr_enabled: Cell<bool>; ocr_command: RefCell<String>;
        paste_process: RefCell<Option<gio::Subprocess>>; pending_copies: Cell<usize>;
        entries: RefCell<Vec<ClipboardEntry>>; secrets: RefCell<Vec<SecretEntry>>;
        entries_total: Cell<usize>; secrets_total: Cell<usize>; rendered_rows: RefCell<Vec<RowKey>>;
        row_cache: RefCell<VecDeque<(RowKey, gtk::ListBoxRow)>>; query: RefCell<String>;
        preview_generation: Cell<u64>; currently_previewed_entry_id: Cell<Option<i64>>;
    }
);

fn bump(c: &Cell<u64>) -> u64 {
    let n = c.get().wrapping_add(1);
    c.set(n);
    n
}

macro_rules! state_ops {
    ($s:ident; $( $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        impl AppState { $( pub(crate) fn $f(&$s, $($a: $t),*) -> $r { $b } )* }
    };
}
state_ops!(self;
    is_cb() -> bool => self.r.view.get() == AppView::Clipboard;
    next_list_gen() -> u64 => self.w.list_generation.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    next_overlay_gen() -> u64 => bump(&self.r.overlay_generation);
    next_serial() -> u64 => { if let Some(p) = self.paste_process.borrow_mut().take() { p.force_exit(); } bump(&self.r.clipboard_serial) };
    dismiss_dialog() -> () => { self.r.prompt_active.set(false); if let Some((rt, p, sc)) = self.r.active_dialog.borrow_mut().take() { rt.remove_overlay(&p); rt.remove_overlay(&sc); } };
    list_req(g: u64, st: usize, lim: usize, sel: usize, keep: bool, known: Option<usize>) -> ListRequest => ListRequest { generation: g, view: self.r.view.get(), query: self.query.borrow().clone(), filter: *self.filter.borrow(), sort: self.r.sort.get(), row_limit: lim, requested_start: st, selected_index: sel, preserve_scroll: keep, known_total: known };
    active_meta() -> (usize, usize, usize, Option<usize>) => { let (st, len, tot) = if self.is_cb() { (self.r.entries_start.get(), self.entries.borrow().len(), self.entries_total.get()) } else { (self.r.secrets_start.get(), self.secrets.borrow().len(), self.secrets_total.get()) }; let sel = self.list.selected_row().and_then(|r| row_rel(&r, st, len)).map(|i| st + i); (st, len, tot, sel) };
    row_index(abs: usize) -> Option<i32> => { let (st, len, _, _) = self.active_meta(); abs.checked_sub(st).filter(|&r| r < len).map(|r| (r + usize::from(st > 0)) as i32) };
    entry_at(r: &gtk::ListBoxRow) -> Option<ClipboardEntry> => { let e = self.entries.borrow(); e.get(row_rel(r, self.r.entries_start.get(), e.len())?).cloned() };
    secret_at(r: &gtk::ListBoxRow) -> Option<SecretEntry> => { let s = self.secrets.borrow(); s.get(row_rel(r, self.r.secrets_start.get(), s.len())?).cloned() };
    current_entry() -> Option<ClipboardEntry> => self.entry_at(&self.list.selected_row()?);
    current_secret() -> Option<SecretEntry> => self.secret_at(&self.list.selected_row()?);
);

pub(crate) fn invalidate_preview_cache(s: &AppState) {
    s.currently_previewed_entry_id.set(None);
    s.r.cur_secret_id.set(None);
}

fn row_rel(row: &gtk::ListBoxRow, start: usize, len: usize) -> Option<usize> {
    let rel = row.index() - i32::from(start > 0);
    (rel >= 0 && (rel as usize) < len).then_some(rel as usize)
}
