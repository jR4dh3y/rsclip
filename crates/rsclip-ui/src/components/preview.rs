use std::{borrow::Cow, cell::RefCell, collections::HashMap, rc::Rc};

use gtk4::{self as gtk, gdk};
use rsclip_core::colors::parse_color;
use rsclip_core::files::{URI_LIST_PREVIEW_MAX_FILES, parse_uri_list_bounded};
use rsclip_core::format::masked_secret;
use rsclip_core::models::{ClipboardEntry, EntryData, SecretEntry};
use rsclip_core::syntax::CodeLanguage;
use sourceview5::prelude::*;

use crate::components::{
    aspect_frame, btn, clear_box, hbox, muted_label, pack, render_details, render_secret_details,
    scroller, section_label, ui, vbox,
};
use crate::highlight::{apply_highlighted_code, create_source_view, setup_source_buffer};
use crate::state::{AfterCopy, AppState, CopySource, PreviewRequest, PreviewResponse};

pub(crate) const MAX_PREVIEW_READ_BYTES: usize = 64 * 1024;
pub(crate) const MAX_PREVIEW_BYTES: usize = 16 * 1024;
pub(crate) const MAX_PREVIEW_LINE_BYTES: usize = 1024;
pub(crate) const MAX_PREVIEW_LINES: usize = 400;
pub(crate) const PREVIEW_LINE_TRUNCATED_MARKER: &str = " …";
pub(crate) const FULL_PREVIEW_TRUNCATED_NOTICE: &str =
    "\n\n[Preview truncated — copy the entry for full content]";
pub(crate) const BINARY_PREVIEW_NOTICE: &str = "[Binary data — copy the entry for full content]";

pub(crate) type PreviewBody = (String, Option<CodeLanguage>);
pub(crate) enum PreviewLoad {
    Body(PreviewBody),
    Payload(String),
}

thread_local! { static IMAGE_CACHE: RefCell<HashMap<String, gdk::Texture>> = RefCell::new(HashMap::new()); }

macro_rules! fns {
    ($( $vis:vis $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( $vis fn $f($($a: $t),*) -> $r { $b } )*
    };
}

fns!(
    pub(crate) prepare_preview_body(raw: &str) -> PreviewBody => (
        bounded_full_preview(raw).into_owned(),
        rsclip_core::syntax::detect_code_language(raw),
    );
    pub(crate) prepare_preview_load(entry: &ClipboardEntry, text: String) -> PreviewLoad => match entry.data {
        EntryData::Text | EntryData::Unknown => PreviewLoad::Body(prepare_preview_body(&text)),
        _ => PreviewLoad::Payload(text),
    };
    pub(crate) build_panel() -> (gtk::Box, gtk::Box, gtk::Box, crate::state::PreviewChannels) => {
        let (shell, preview, details) = (ui!(vbox(8, "preview-pane") => set_vexpand(true)), ui!(vbox(8, "") => set_vexpand(true)), ui!(vbox(4, "details-panel") => set_hexpand(true)));
        pack!(shell; &scroller(&preview, 150, 64, gtk::PolicyType::Never), &details);
        let text_buffer = gtk::TextBuffer::new(None);
        let tv = ui!(gtk::TextView::with_buffer(&text_buffer) => set_editable(false), set_cursor_visible(false), set_wrap_mode(gtk::WrapMode::WordChar), set_monospace(true), set_vexpand(true), set_left_margin(8), set_right_margin(8), add_css_class("preview-text"));
        (shell, preview, details, crate::state::PreviewChannels { text: scroller(&tv, 0, 80, gtk::PolicyType::Never), text_buffer, code: std::cell::OnceCell::new() })
    };
    reset_panes(s: &AppState, ocr: bool) -> () => { clear_box(&s.preview); clear_box(&s.details); s.ocr_button.set_opacity(if ocr { 1.0 } else { 0.0 }); s.ocr_button.set_sensitive(ocr); };
    show_plain(s: &AppState, text: &str) -> () => { s.channels.text_buffer.set_text(text); s.channels.text.vadjustment().set_value(0.0); s.preview.append(&s.channels.text); };
    pub(crate) clear_preview_state(s: &Rc<AppState>) -> () => { crate::state::invalidate_preview_cache(s); reset_panes(s, false); s.channels.text_buffer.set_text(""); if let Some(c) = s.channels.code.get() { c.buffer.set_text(""); } };
    pub(crate) apply_preview_response(s: &Rc<AppState>, resp: PreviewResponse) -> () => {
        let (mut e, g) = (resp.request.entry, resp.request.generation);
        if s.currently_previewed_entry_id.get() != Some(e.id) || s.preview_generation.get() != g { return; }
        s.preview_generation.set(g.wrapping_add(1));
        match resp.load {
            Ok(Some(PreviewLoad::Body(b))) => { e.code_lang = b.1; render_preview_content(s, &e, Some(b)); }
            Ok(Some(PreviewLoad::Payload(t))) => { e.text_content = Some(t); render_preview_content(s, &e, None); }
            _ => render_preview_content(s, &e, None),
        }
    };
    show_body(s: &Rc<AppState>, body: &PreviewBody) -> () => {
        let (text, lang) = body;
        let Some(lang) = *lang else { if let Some(c) = s.channels.code.get() { c.buffer.set_text(""); } return show_plain(s, text); };
        s.channels.text_buffer.set_text("");
        let c = s.channels.code.get_or_init(|| { let buffer = setup_source_buffer("", lang); crate::state::CodePreview { scroller: scroller(&create_source_view(&buffer), 0, 80, gtk::PolicyType::Automatic), buffer } });
        apply_highlighted_code(&c.buffer, text, lang);
        c.scroller.vadjustment().set_value(0.0);
        c.scroller.hadjustment().set_value(0.0);
        s.preview.append(&c.scroller);
    };
    copy_header(s: &Rc<AppState>, head: &str, extra: Option<&gtk::Label>, label: &str, payload: String, rep: (&'static str, &'static str)) -> () => {
        let header = ui!(hbox(8, "") => set_hexpand(true));
        header.append(&ui!(section_label(head) => set_hexpand(true)));
        if let Some(w) = extra { header.append(w); }
        let st = Rc::clone(s);
        header.append(&btn(label, "primary-button", move |_| crate::events::report(&st, rep.1, crate::actions::clipboard::queue_copy(&st, CopySource::Text(payload.clone()), AfterCopy::Report(rep.0, rep.1)))));
        s.preview.append(&header);
    };
    load_texture(path: &str) -> Option<gdk::Texture> => {
        let (_, w, h) = gdk_pixbuf::Pixbuf::file_info(path)?;
        if w <= 1600 && h <= 1600 { return gdk::Texture::from_filename(path).ok(); }
        let pb = gdk_pixbuf::Pixbuf::from_file_at_scale(path, 1600, 1600, true).ok()?;
        let fmt = if pb.has_alpha() { gdk::MemoryFormat::R8g8b8a8 } else { gdk::MemoryFormat::R8g8b8 };
        Some(gdk::MemoryTexture::new(pb.width(), pb.height(), fmt, &pb.read_pixel_bytes(), pb.rowstride() as usize).upcast())
    };
    pub(crate) render_secret_preview(s: &Rc<AppState>, secret: &SecretEntry) -> () => {
        if s.r.cur_secret_id.get() == Some(secret.id) { return; }
        s.r.cur_secret_id.set(Some(secret.id));
        s.currently_previewed_entry_id.set(None);
        reset_panes(s, false);
        let (masked, val) = (bounded_full_preview(&masked_secret(&secret.value)).into_owned(), bounded_full_preview(&secret.value).into_owned());
        show_plain(s, &masked);
        let (actions, st1, st2, st3) = (hbox(8, ""), Rc::clone(s), Rc::clone(s), Rc::clone(s));
        let (sec, buf) = (secret.clone(), s.channels.text_buffer.clone());
        let win = s.list.root().and_then(|r| r.downcast::<gtk::Window>().ok());
        pack!(actions;
            &btn("Copy", "", move |_| crate::events::report(&st1, "Copy failed", crate::actions::clipboard::queue_secret_copy(&st1, &sec, AfterCopy::REPORT_SECRET))),
            &btn("Reveal", "", move |b| { let on = b.label().as_deref() == Some("Reveal"); buf.set_text(if on { &val } else { &masked }); b.set_label(if on { "Hide" } else { "Reveal" }); }),
            &btn("Rename", "", move |_| if let Some(w) = &win { crate::actions::rename_current_secret_dialog(&st2, w); }),
            &btn("Delete", "destructive-button", move |_| match crate::actions::delete_current(&st3) { Ok(()) => crate::actions::set_footer(&st3, "Deleted secret"), Err(e) => crate::actions::set_footer(&st3, &format!("Delete failed: {e:#}")) }),
        );
        s.preview.append(&actions);
        render_secret_details(&s.details, secret);
    };
    pub(crate) render_preview(s: &Rc<AppState>, entry: &ClipboardEntry) -> () => {
        if s.currently_previewed_entry_id.get() == Some(entry.id) { return; }
        s.currently_previewed_entry_id.set(Some(entry.id));
        if s.r.cur_secret_id.take().is_some() { s.channels.text_buffer.set_text(""); reset_panes(s, false); }
        let pg = s.preview_generation.get().wrapping_add(1);
        s.preview_generation.set(pg);
        let bg = entry.text_content.is_none() && matches!(entry.data, EntryData::Text | EntryData::Unknown | EntryData::File { .. });
        if bg && s.w.preview_tx.send(PreviewRequest { entry: entry.clone(), generation: pg }).is_ok() {
            let (st, e) = (Rc::clone(s), entry.clone());
            gtk::glib::timeout_add_local_once(std::time::Duration::from_millis(40), move || {
                if st.currently_previewed_entry_id.get() == Some(e.id) && st.preview_generation.get() == pg { render_preview_content(&st, &e, None); }
            });
        } else { render_preview_content(s, entry, None); }
    };
    render_preview_content(s: &Rc<AppState>, entry: &ClipboardEntry, body: Option<PreviewBody>) -> () => {
        reset_panes(s, matches!(&entry.data, EntryData::Image { .. }) && s.ocr_enabled.get());
        let mut files = None;
        match &entry.data {
            EntryData::Image { file_path, ocr_text, .. } => {
                render_image_preview(s, file_path);
                if let Some(ocr) = ocr_text.as_deref().filter(|t| !t.is_empty()) {
                    copy_header(s, "OCR", None, "Copy OCR", ocr.into(), ("Copied OCR text", "Copy OCR failed"));
                    show_plain(s, &bounded_full_preview(ocr));
                }
            }
            EntryData::Color { value, .. } => {
                let sw = ui!(gtk::DrawingArea::new() => set_hexpand(true), set_vexpand(true), add_css_class("color-swatch"));
                let (r, g, b) = parse_color(value).map_or((51, 51, 51), |c| c.rgb);
                sw.set_draw_func(move |_, cr, w, h| if w > 0 && h > 0 { cr.set_source_rgb(f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0); cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h)); let _ = cr.fill(); });
                s.preview.append(&aspect_frame(16.0 / 9.0, &sw));
                show_plain(s, &bounded_full_preview(value));
            }
            EntryData::Link { url, .. } => show_plain(s, &bounded_full_preview(url)),
            EntryData::File { .. } => files = render_file_preview(s, entry),
            EntryData::Text | EntryData::Unknown => {
                let raw = entry.text_content.as_deref().or(entry.preview_text.as_deref());
                match body {
                    Some(b) => show_body(s, &b),
                    None if raw.is_none() && matches!(entry.data, EntryData::Unknown) => show_plain(s, BINARY_PREVIEW_NOTICE),
                    None => show_body(s, &prepare_preview_body(raw.unwrap_or(""))),
                }
            }
        }
        let missing_lbl = render_details(&s.details, entry, files.as_ref().map(|f| (f.0.len(), f.1)));
        if let Some((paths, trunc, status, txt)) = files {
            let (st, pg) = (Rc::clone(s), s.preview_generation.get());
            gtk::glib::spawn_future_local(async move {
                let Ok(m) = gio::spawn_blocking(move || paths.iter().filter(|p| !p.exists()).count()).await else { return; };
                if st.preview_generation.get() != pg { return; }
                if m > 0 { status.set_text(&format!("{txt}, {m} missing")); }
                if let Some(v) = missing_lbl { v.set_text(&format!("{m}{}", if trunc { "+" } else { "" })); }
            });
        }
    };
    render_image_preview(s: &Rc<AppState>, file_path: &str) -> () => {
        let pic = ui!(gtk::Picture::new() => set_content_fit(gtk::ContentFit::Contain), set_can_shrink(true), set_hexpand(true), set_vexpand(true));
        if let Some(t) = IMAGE_CACHE.with(|c| c.borrow().get(file_path).cloned()) {
            pic.set_paintable(Some(&t));
            return s.preview.append(&aspect_frame(t.width() as f32 / t.height().max(1) as f32, &pic));
        }
        let frame = aspect_frame(16.0 / 9.0, &pic);
        s.preview.append(&frame);
        let (st, pg, path) = (Rc::clone(s), s.preview_generation.get(), file_path.to_owned());
        gtk::glib::spawn_future_local(async move {
            let dp = path.clone();
            let tex = gio::spawn_blocking(move || load_texture(&dp)).await.ok().flatten();
            if let Some(t) = &tex { IMAGE_CACHE.with(|c| { let mut c = c.borrow_mut(); if c.len() >= 6 { c.clear(); } c.insert(path, t.clone()); }); }
            if st.preview_generation.get() != pg { return; }
            if let Some(t) = tex { frame.set_ratio((t.width() as f32 / t.height().max(1) as f32).clamp(0.2, 8.0)); pic.set_paintable(Some(&t)); }
            else if frame.parent().is_some() { let lbl = muted_label("Image preview is unavailable"); st.preview.insert_child_after(&lbl, Some(&frame)); st.preview.remove(&frame); }
        });
    };
    render_file_preview(s: &Rc<AppState>, entry: &ClipboardEntry) -> Option<(Vec<std::path::PathBuf>, bool, gtk::Label, String)> => {
        let Some(payload) = entry.text_content.as_deref() else { s.preview.append(&muted_label("File list is unavailable")); return None; };
        let b = parse_uri_list_bounded(payload, URI_LIST_PREVIEW_MAX_FILES, MAX_PREVIEW_READ_BYTES);
        if b.files.is_empty() { show_plain(s, &bounded_full_preview(payload)); return None; }
        let joined = b.files.iter().map(|f| f.path.to_string_lossy()).collect::<Vec<_>>().join("\n");
        let (n, p) = (b.files.len(), if b.truncated { "+" } else { "" });
        let txt = format!("{n}{p} file{}", if n == 1 && !b.truncated { "" } else { "s" });
        let status = muted_label(&txt);
        copy_header(s, "Files", Some(&status), "Copy paths", joined.clone(), ("Copied paths", "Copy paths failed"));
        if b.truncated { s.preview.append(&muted_label("[File list truncated — copy the entry for the full list]")); }
        show_plain(s, &bounded_full_preview(&joined));
        Some((b.files.into_iter().map(|f| f.path).collect(), b.truncated, status, txt))
    };
);

pub(crate) fn bounded_full_preview(text: &str) -> Cow<'_, str> {
    if text.as_bytes().contains(&0) {
        return Cow::Borrowed(BINARY_PREVIEW_NOTICE);
    }
    let ok = text.len() <= MAX_PREVIEW_BYTES
        && text
            .split('\n')
            .enumerate()
            .all(|(i, l)| i < MAX_PREVIEW_LINES && l.len() <= MAX_PREVIEW_LINE_BYTES);
    if ok {
        return Cow::Borrowed(text);
    }
    let (mut out, mut trunc) = (
        String::with_capacity(
            MAX_PREVIEW_BYTES.min(text.len()) + FULL_PREVIEW_TRUNCATED_NOTICE.len(),
        ),
        false,
    );
    for (i, line) in text.split('\n').enumerate() {
        if i == MAX_PREVIEW_LINES || (i > 0 && out.len() >= MAX_PREVIEW_BYTES) {
            trunc = true;
            break;
        }
        if i > 0 {
            out.push('\n');
        }
        let budget = MAX_PREVIEW_BYTES.saturating_sub(out.len());
        let lim = MAX_PREVIEW_LINE_BYTES.min(budget);
        if line.len() <= lim {
            out.push_str(line);
            continue;
        }
        out.push_str(&line[..line.floor_char_boundary(lim)]);
        trunc = true;
        if lim == budget {
            break;
        }
        out.push_str(PREVIEW_LINE_TRUNCATED_MARKER);
    }
    if trunc {
        out.push_str(FULL_PREVIEW_TRUNCATED_NOTICE);
    }
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_preview_bounds_and_edge_cases() {
        const {
            assert!(
                MAX_PREVIEW_LINE_BYTES <= 2 * 1024
                    && MAX_PREVIEW_BYTES <= 32 * 1024
                    && MAX_PREVIEW_LINES <= 1_000
            )
        };
        let (max_body, max_line) = (
            MAX_PREVIEW_BYTES + PREVIEW_LINE_TRUNCATED_MARKER.len(),
            MAX_PREVIEW_LINE_BYTES + PREVIEW_LINE_TRUNCATED_MARKER.len(),
        );
        for payload in [
            "QUJD".repeat(16 * 1024),
            "x".repeat(1024 * 1024),
            "🦀".repeat(MAX_PREVIEW_BYTES),
            "{\"k\": \"v\"},\n".repeat(2_000),
            "\n".repeat(100_000),
        ] {
            let p = bounded_full_preview(&payload);
            let body = p
                .strip_suffix(FULL_PREVIEW_TRUNCATED_NOTICE)
                .expect("notice");
            assert!(
                body.len() <= max_body
                    && body.split('\n').count() <= MAX_PREVIEW_LINES
                    && body.split('\n').all(|l| l.len() <= max_line)
            );
        }
        assert!(matches!(
            bounded_full_preview("plain short text"),
            Cow::Borrowed("plain short text")
        ));
        assert!(matches!(
            bounded_full_preview("abc\0def"),
            Cow::Borrowed(BINARY_PREVIEW_NOTICE)
        ));
        assert_eq!(
            bounded_full_preview(&"x".repeat(MAX_PREVIEW_BYTES)),
            "x".repeat(MAX_PREVIEW_LINE_BYTES)
                + PREVIEW_LINE_TRUNCATED_MARKER
                + FULL_PREVIEW_TRUNCATED_NOTICE
        );
    }
}
