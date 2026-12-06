pub(crate) mod list;
pub(crate) mod preview;

use gtk4::{self as gtk, prelude::*};
use rsclip_core::format::{format_full_time, human_size};
use rsclip_core::models::{ClipboardEntry, EntryData, EntryKind, SecretEntry};

pub(crate) const SEARCH_ENTRY_DELAY_MS: u32 = 0;
pub(crate) const CLIPBOARD_HINTS: &str = "Tab: switch tab | Enter: paste | Ctrl+C: copy | Ctrl+S: secret | Ctrl+P: pin | Ctrl+D: delete | Esc: close";
pub(crate) const SECRETS_HINTS: &str =
    "Tab: switch tab | Enter: paste | Ctrl+C: copy | Ctrl+E: rename | Ctrl+D: delete | Esc: close";

macro_rules! ui {
    ($init:expr => $($m:ident($($a:expr),*)),* $(,)?) => {{ let w = $init; $( w.$m($($a),*); )* w }};
}
macro_rules! pack { ($p:expr; $($c:expr),* $(,)?) => {{ $( $p.append($c); )* }}; }
macro_rules! on {
    ($w:expr => $sig:ident($s:expr => |$st:ident $(, $a:pat_param)*| $body:expr)) => {{
        let $st = std::rc::Rc::clone($s);
        $w.$sig(move |$($a),*| $body);
    }};
}
macro_rules! helpers {
    ($( $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( pub(crate) fn $f($($a: $t),*) -> $r { $b } )*
    };
}
pub(crate) use {on, pack, ui};

fn gbox(o: gtk::Orientation, s: i32, c: &str) -> gtk::Box {
    let b = gtk::Box::new(o, s);
    if !c.is_empty() {
        b.add_css_class(c);
    }
    b
}
pub(crate) type Topbar = (
    gtk::Box,
    gtk::Button,
    gtk::Button,
    gtk::SearchEntry,
    gtk::DropDown,
    gtk::Label,
);

helpers!(
    clear_box(c: &gtk::Box) -> () => while let Some(ch) = c.first_child() { c.remove(&ch); };
    clear_list(l: &gtk::ListBox) -> () => while let Some(ch) = l.first_child() { l.remove(&ch); };
    vbox(s: i32, c: &str) -> gtk::Box => gbox(gtk::Orientation::Vertical, s, c);
    hbox(s: i32, c: &str) -> gtk::Box => gbox(gtk::Orientation::Horizontal, s, c);
    label(text: &str, cls: &str, wrap: bool) -> gtk::Label => { let l = ui!(gtk::Label::new(Some(text)) => set_xalign(0.0), set_wrap(wrap)); if !cls.is_empty() { l.add_css_class(cls); } l };
    muted_label(text: &str) -> gtk::Label => label(text, "muted", true);
    section_label(text: &str) -> gtk::Label => label(text, "entry-title", false);
    scroller(child: &impl IsA<gtk::Widget>, w: i32, h: i32, hp: gtk::PolicyType) -> gtk::ScrolledWindow => ui!(gtk::ScrolledWindow::new() => set_min_content_width(w), set_min_content_height(h), set_vexpand(true), set_hscrollbar_policy(hp), set_propagate_natural_height(false), set_child(Some(child)));
    aspect_frame(ratio: f32, child: &impl IsA<gtk::Widget>) -> gtk::AspectFrame => ui!(gtk::AspectFrame::new(0.5, 0.5, ratio.clamp(0.2, 8.0), false) => set_hexpand(true), set_vexpand(true), set_child(Some(child)));
    btn(text: &str, cls: &str, f: impl Fn(&gtk::Button) + 'static) -> gtk::Button => { let b = gtk::Button::with_label(text); if !cls.is_empty() { b.add_css_class(cls); } b.connect_clicked(f); b };
    render_secret_details(c: &gtk::Box, s: &SecretEntry) -> () => { render_detail_rows(c, &[("Type", "secret".into()), ("Updated", format_full_time(s.updated_at)), ("Created", format_full_time(s.created_at)), ("Copied", s.use_count.to_string())]); };
);

pub(crate) fn build_topbar(ph: &str) -> Topbar {
    let c = hbox(7, "topbar");
    let hb = ui!(gtk::Button::with_label("Clipboard") => add_css_class("mode-button"), add_css_class("active-mode"));
    let sb = ui!(gtk::Button::with_label("Secrets") => add_css_class("mode-button"));
    let search = ui!(gtk::SearchEntry::new() => set_search_delay(SEARCH_ENTRY_DELAY_MS), set_placeholder_text(Some(ph)), add_css_class("search-box"), set_hexpand(true));
    let filter = ui!(gtk::DropDown::from_strings(&["All", "Code", "Text", "Images", "Files", "Links", "Colors", "Pinned"]) => add_css_class("filter-select"));
    let count = ui!(gtk::Label::new(Some("Entries 0")) => add_css_class("topbar-count"), set_width_chars(10), set_xalign(0.5));
    pack!(c; &hb, &sb, &search, &filter, &count);
    (c, hb, sb, search, filter, count)
}

pub(crate) fn build_footer(hints: bool) -> (gtk::Box, gtk::Label, gtk::Button) {
    let c = ui!(hbox(6, "footer") => set_valign(gtk::Align::Center));
    let f = ui!(label(if hints { CLIPBOARD_HINTS } else { "" }, "footer-label", false) => add_css_class("muted"), set_single_line_mode(true), set_ellipsize(gtk::pango::EllipsizeMode::End), set_hexpand(true));
    let ocr = ui!(gtk::Button::with_label("OCR") => add_css_class("ocr-button"), set_opacity(0.0), set_sensitive(false));
    pack!(c; &f, &ocr);
    (c, f, ocr)
}

pub(crate) fn render_details(
    c: &gtk::Box,
    e: &ClipboardEntry,
    files: Option<(usize, bool)>,
) -> Option<gtk::Label> {
    let lang = (e.kind == EntryKind::Text)
        .then(|| {
            e.code_lang.or_else(|| {
                e.text_content
                    .as_deref()
                    .and_then(rsclip_core::syntax::detect_code_language)
            })
        })
        .flatten();
    let ty = lang.map_or_else(
        || e.kind.to_string(),
        |l| format!("Code ({})", l.display_name()),
    );
    let mut rows = vec![("Type", ty)];
    let mut missing = None;
    if matches!(e.data, EntryData::File { .. }) {
        let (n, trunc) = files.unwrap_or((0, false));
        rows.push(("Files", format!("{n}{}", if trunc { "+" } else { "" })));
        missing = Some(rows.len());
        rows.push(("Missing", if n == 0 { "0" } else { "…" }.into()));
    }
    rows.extend([
        ("MIME", e.mime_type.clone()),
        ("Size", human_size(e.size_bytes)),
        ("First copied", format_full_time(e.copied_at)),
    ]);
    let mut vals = render_detail_rows(c, &rows);
    missing
        .filter(|_| files.is_some_and(|(s, _)| s > 0))
        .map(|i| vals.swap_remove(i))
}

fn render_detail_rows(c: &gtk::Box, rows: &[(&str, String)]) -> Vec<gtk::Label> {
    let grid = ui!(vbox(6, "details-grid") => set_hexpand(true));
    let out = rows.iter().map(|(k, v)| {
        let row = ui!(hbox(12, "details-row") => set_hexpand(true));
        let key = ui!(muted_label(k) => add_css_class("details-key"), set_width_request(96));
        let val = ui!(label(v, "details-value", true) => set_hexpand(true), set_xalign(1.0), set_justify(gtk::Justification::Right), set_wrap_mode(gtk::pango::WrapMode::WordChar), set_selectable(true));
        pack!(row; &key, &val);
        grid.append(&row);
        val
    }).collect();
    c.append(&grid);
    out
}
