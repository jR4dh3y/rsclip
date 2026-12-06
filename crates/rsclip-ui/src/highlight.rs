use std::{cell::RefCell, collections::HashMap};

use rsclip_core::syntax::CodeLanguage;
use sourceview5::{
    Buffer, Language, LanguageManager, StyleScheme, StyleSchemeManager, View, prelude::*,
};

use crate::components::ui;

const SCHEME_XML: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<style-scheme id="rsclip-dark" _name="rsclip Dark" version="1.0">
  <metadata><property name="variant">dark</property></metadata>
  <color name="blue_2" value="#62A0EA"/><color name="dark_1" value="#777777"/><color name="dark_2" value="#6e6a86"/>
  <color name="light_5" value="#dcd9e7"/><color name="light_7" value="#9A9996"/><color name="orange_2" value="#FFA348"/>
  <color name="orange_4" value="#E66100"/><color name="red_1" value="#F66151"/><color name="teal_2" value="#5BC8AF"/>
  <color name="teal_3" value="#33B2A4"/><color name="violet_2" value="#7D8AC7"/>
  <style name="text" foreground="light_5"/><style name="line-numbers" foreground="dark_2"/>
  <style name="current-line-number" foreground="light_5" bold="true"/><style name="cursor" foreground="light_5"/>
  <style name="bracket-match" bold="true"/><style name="def:comment" foreground="dark_1" italic="true"/>
  <style name="def:doc-comment-element" foreground="light_7"/><style name="def:constant" foreground="violet_2"/>
  <style name="def:string" foreground="teal_2"/><style name="def:special-char" foreground="red_1"/>
  <style name="def:number" foreground="orange_2"/><style name="def:floating-point" foreground="orange_2"/>
  <style name="def:decimal" foreground="orange_2"/><style name="def:base-n-integer" foreground="orange_2"/>
  <style name="def:identifier" foreground="light_5"/><style name="def:function" foreground="blue_2"/>
  <style name="def:type" foreground="teal_2" bold="true"/><style name="def:statement" foreground="orange_2" bold="true"/>
  <style name="def:keyword" foreground="orange_2" bold="true"/><style name="def:operator" foreground="orange_2"/>
  <style name="def:preprocessor" foreground="orange_4"/><style name="def:boolean" foreground="violet_2"/>
  <style name="def:heading" foreground="teal_3" bold="true"/><style name="def:inline-code" foreground="violet_2"/>
</style-scheme>"##;

static INIT_SCHEME: std::sync::Once = std::sync::Once::new();
thread_local! {
    static LANG_CACHE: RefCell<HashMap<CodeLanguage, Language>> = RefCell::new(HashMap::new());
    static SCHEME_CACHE: RefCell<Option<Option<StyleScheme>>> = const { RefCell::new(None) };
    static KEEPALIVE: RefCell<HashMap<CodeLanguage, Buffer>> = RefCell::new(HashMap::new());
}

macro_rules! fns {
    ($( $vis:vis $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( $vis fn $f($($a: $t),*) -> $r { $b } )*
    };
}

fns!(
    cached_lang(lang: CodeLanguage) -> Option<Language> => LANG_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(l) = c.get(&lang) { return Some(l.clone()); }
        let l = LanguageManager::default().language(lang.sourceview_id())?;
        c.insert(lang, l.clone());
        Some(l)
    });
    retain_contexts(lang: CodeLanguage, language: &Language) -> () => KEEPALIVE.with(|k| {
        k.borrow_mut().entry(lang).or_insert_with(|| { let b = Buffer::new(None); b.set_language(Some(language)); b });
    });
    cached_scheme() -> Option<StyleScheme> => SCHEME_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(s) = c.as_ref() { return s.clone(); }
        INIT_SCHEME.call_once(|| {
            let dir = std::env::temp_dir().join("rsclip-gtksourceview/styles");
            if std::fs::create_dir_all(&dir).is_ok() {
                let _ = std::fs::write(dir.join("rsclip-dark.xml"), SCHEME_XML);
                let sm = StyleSchemeManager::default();
                sm.append_search_path(&dir.to_string_lossy());
                sm.force_rescan();
            }
        });
        let sm = StyleSchemeManager::default();
        let s = sm.scheme("rsclip-dark").or_else(|| sm.scheme("Adwaita-dark")).or_else(|| sm.scheme("classic-dark"));
        *c = Some(s.clone());
        s
    });
    pub(crate) warm_languages_while_hidden(window: &gtk4::ApplicationWindow) -> () => {
        use gtk4::prelude::*;
        let win = window.downgrade();
        let mut pending = CodeLanguage::ALL.into_iter();
        gtk4::glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
            let Some(w) = win.upgrade() else { return gtk4::glib::ControlFlow::Break };
            if w.is_visible() { return gtk4::glib::ControlFlow::Continue; }
            let Some(lang) = pending.next() else { return gtk4::glib::ControlFlow::Break };
            if let Some(l) = cached_lang(lang) { retain_contexts(lang, &l); }
            gtk4::glib::ControlFlow::Continue
        });
    };
    pub(crate) apply_highlighted_code(buf: &Buffer, code: &str, lang: CodeLanguage) -> () => {
        let l = cached_lang(lang);
        if let Some(ref language) = l { retain_contexts(lang, language); }
        if buf.language().as_ref() != l.as_ref() { buf.set_language(l.as_ref()); }
        buf.set_highlight_syntax(l.is_some());
        buf.set_text(code);
    };
    pub setup_source_buffer(code: &str, lang: CodeLanguage) -> Buffer => {
        let buf = Buffer::new(None);
        if let Some(s) = cached_scheme() { buf.set_style_scheme(Some(&s)); }
        apply_highlighted_code(&buf, code, lang);
        buf
    };
    pub create_source_view(buffer: &Buffer) -> View => ui!(View::with_buffer(buffer) => set_show_line_numbers(true), set_editable(false), set_cursor_visible(false), set_monospace(true), set_wrap_mode(gtk4::WrapMode::None), set_vexpand(true), set_hexpand(true), set_tab_width(4), set_top_margin(6), set_bottom_margin(6), set_left_margin(8), set_right_margin(8), set_highlight_current_line(false), add_css_class("sourceview-code"));
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sourceview_languages_scheme_and_buffer() {
        if gtk4::init().is_err() {
            return;
        }
        for lang in CodeLanguage::ALL {
            assert!(
                cached_lang(lang).is_some(),
                "missing GtkSourceView language for {lang:?}"
            );
        }
        let code = "def foo():\n    return 42\n";
        let buf = setup_source_buffer(code, CodeLanguage::Python);
        assert_eq!(buf.text(&buf.start_iter(), &buf.end_iter(), false), code);
        assert!(buf.is_highlight_syntax() && buf.style_scheme().is_some());
    }
}
