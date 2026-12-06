use std::{cell::RefCell, collections::HashMap, path::Path};

use gtk4::{self as gtk, prelude::*};
use rsclip_core::favicons::domain_cache_key;
use rsclip_core::files::parse_uri_list_bounded;
use rsclip_core::format::relative_time;
use rsclip_core::models::{ClipboardEntry, EntryData, EntryKind, SecretEntry};
use rsclip_core::syntax::CodeLanguage;

use crate::components::{hbox, label, scroller, ui, vbox};

thread_local! { static FAVICON_CACHE: RefCell<HashMap<String, Option<gdk_pixbuf::Pixbuf>>> = RefCell::new(HashMap::new()); }

macro_rules! fns {
    ($( $vis:vis $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( $vis fn $f($($a: $t),*) -> $r { $b } )*
    };
}

fns!(
    pub(crate) clear_favicon_cache() -> () => FAVICON_CACHE.with(|c| c.borrow_mut().clear());
    pub(crate) build_panel() -> (gtk::ScrolledWindow, gtk::ListBox, gtk::Adjustment) => {
        let list = ui!(gtk::ListBox::new() => add_css_class("entry-list"), set_selection_mode(gtk::SelectionMode::Single));
        let sc = ui!(scroller(&list, 220, 0, gtk::PolicyType::Never) => add_css_class("sidebar"));
        let adj = sc.vadjustment();
        list.set_adjustment(Some(&adj));
        (sc, list, adj)
    };
    centered(cls: &str, w: i32, h: i32, tip: &str, child: &impl IsA<gtk::Widget>) -> gtk::CenterBox => ui!(gtk::CenterBox::new() => add_css_class(cls), set_tooltip_text(Some(tip)), set_size_request(w, h), set_halign(gtk::Align::Center), set_valign(gtk::Align::Center), set_center_widget(Some(child)));
    pub(crate) secret_row(s: &SecretEntry) -> gtk::ListBoxRow => row_shell(&s.alias, &relative_time(s.updated_at), None, false);
    resolve_entry_language(e: &ClipboardEntry) -> Option<CodeLanguage> => (e.kind == EntryKind::Text).then(|| e.code_lang.or_else(|| { let txt = e.text_content.is_some().then(|| e.preview_text.as_deref().or(e.text_content.as_deref()))??; rsclip_core::syntax::detect_code_language(txt) })).flatten();
    icon_meta(e: &ClipboardEntry, lang: Option<CodeLanguage>) -> (&'static str, Option<String>, String) => match &e.data {
        EntryData::Color { value, .. } => ("\u{f53f}", Some(value.clone()), "Color".into()),
        EntryData::File { .. } => ("\u{f07b}", Some("#79b8ff".into()), "File".into()),
        EntryData::Image { .. } => ("\u{f03e}", Some("#85e89d".into()), "Image".into()),
        EntryData::Text | EntryData::Unknown => match lang {
            Some(l) => (l.nerd_icon(), Some(l.nerd_color().into()), l.display_name().into()),
            None if matches!(e.data, EntryData::Unknown) => ("\u{f059}", None, "Unknown".into()),
            None => ("\u{f0219}", None, "Text".into()),
        },
        EntryData::Link { .. } => unreachable!(),
    };
);

fn row_shell(title: &str, sub: &str, icon: Option<gtk::Widget>, pinned: bool) -> gtk::ListBoxRow {
    let outer = ui!(hbox(8, "entry-row-content") => set_hexpand(true));
    if let Some(ic) = icon {
        outer.append(&ic);
    }
    let text = ui!(vbox(3, "") => set_hexpand(true));
    for (s, cls) in [(title, "entry-title"), (sub, "entry-subtitle")] {
        text.append(&ui!(label(s, cls, false) => set_ellipsize(gtk::pango::EllipsizeMode::End)));
    }
    outer.append(&text);
    if pinned {
        let l = ui!(gtk::Label::new(Some("\u{f08d}")) => add_css_class("badge-nerd-icon"));
        outer.append(&centered("kind-badge", 28, 28, "Pinned", &l));
    }
    ui!(gtk::ListBoxRow::new() => add_css_class("entry-row"), set_child(Some(&outer)))
}

pub(crate) fn entry_row(entry: &ClipboardEntry, favicon_dir: &Path) -> gtk::ListBoxRow {
    let lang = resolve_entry_language(entry);
    let icon = match &entry.data {
        EntryData::Link { domain, .. } => link_icon(favicon_dir, domain),
        _ => {
            let (glyph, color, tip) = icon_meta(entry, lang);
            let l = ui!(gtk::Label::new(None) => add_css_class("entry-kind-nerd"), set_tooltip_text(Some(&tip)), set_width_request(28), set_halign(gtk::Align::Center), set_valign(gtk::Align::Center));
            if let Some(c) = color {
                l.set_markup(&format!("<span foreground=\"{c}\">{glyph}</span>"));
            } else {
                l.set_text(glyph);
            }
            l.upcast()
        }
    };
    row_shell(
        &entry.title,
        &subtitle(entry, lang),
        Some(icon),
        entry.pinned,
    )
}

fn link_icon(dir: &Path, domain: &str) -> gtk::Widget {
    let pb = FAVICON_CACHE.with(|c| {
        c.borrow_mut()
            .entry(domain.into())
            .or_insert_with(|| {
                let p = dir.join(format!("{}.png", domain_cache_key(domain)));
                gdk_pixbuf::Pixbuf::from_file_at_scale(p, 20, 20, true).ok()
            })
            .clone()
    });
    let child: gtk::Widget = if let Some(pb) = pb {
        ui!(gtk::Image::from_pixbuf(Some(&pb)) => add_css_class("link-favicon"), set_size_request(20, 20)).upcast()
    } else {
        ui!(gtk::Label::new(Some("\u{f0c1}")) => add_css_class("link-favicon"), add_css_class("entry-kind-nerd"), set_size_request(20, 20)).upcast()
    };
    centered(
        "link-favicon-slot",
        28,
        20,
        if domain.is_empty() { "Link" } else { domain },
        &child,
    )
    .upcast()
}

fn subtitle(e: &ClipboardEntry, lang: Option<CodeLanguage>) -> String {
    if matches!(&e.data, EntryData::File { .. })
        && let Some(p) = e.text_content.as_deref().or(e.preview_text.as_deref())
    {
        let b = parse_uri_list_bounded(p, 50, 4096);
        if !b.files.is_empty() {
            let (n, plus) = (b.files.len(), if b.truncated { "+" } else { "" });
            return format!("{n} file{}{plus}", if n == 1 { "" } else { "s" });
        }
    }
    let t = relative_time(e.updated_at);
    match lang {
        Some(l) if e.kind == EntryKind::Text => format!("{t} • {}", l.display_name()),
        _ => t,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_entry(id: i64, text: &str) -> ClipboardEntry {
        ClipboardEntry {
            id,
            content_hash: format!("h-{id}"),
            kind: EntryKind::Text,
            mime_type: "text/plain".into(),
            title: text.into(),
            preview_text: Some(text.into()),
            text_content: Some(text.into()),
            pinned: false,
            copied_at: 1700000000,
            updated_at: 1700000000,
            last_used_at: None,
            use_count: 0,
            size_bytes: 100,
            data: EntryData::Text,
            code_lang: None,
        }
    }

    #[test]
    fn resolves_code_and_plain_text_icons_and_subtitles() {
        let code = test_entry(1, "fn main() {\n    println!(\"hi\");\n}");
        let l = resolve_entry_language(&code);
        assert!(icon_meta(&code, l).2 == "Rust" && subtitle(&code, l).contains("Rust"));
        let prose = test_entry(2, "Meeting at 3pm today with Alice");
        let pl = resolve_entry_language(&prose);
        assert!(icon_meta(&prose, pl).2 == "Text" && !subtitle(&prose, pl).contains("•"));
    }
}
