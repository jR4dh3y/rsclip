use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use anyhow::Result;
use gio::prelude::*;
use gtk4::{self as gtk, prelude::*};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use rsclip_core::{
    AppConfig, RsclipPaths,
    models::{EntryFilter, SortMode},
};

use crate::actions::{
    refresh::{queue_window, refresh_entries},
    update_mode_controls,
};
use crate::components::{build_footer, build_topbar, list, pack, preview, ui, vbox};
use crate::state::{AppState, AppView, Runtime};

pub(crate) struct UiRuntime {
    pub(crate) state: Rc<AppState>,
    pub(crate) window: gtk::ApplicationWindow,
    _config_monitor: Rc<crate::config_reload::ConfigWatcher>,
    _hold: gio::ApplicationHoldGuard,
}
impl UiRuntime {
    pub(crate) fn show_reset(&self) -> Result<()> {
        show_overlay(&self.state, &self.window);
        Ok(())
    }
}

macro_rules! fns {
    ($( $vis:vis $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( $vis fn $f($($a: $t),*) -> $r { $b } )*
    };
}

fns!(
    pub(crate) toggle_overlay(s: &Rc<AppState>, w: &gtk::ApplicationWindow) -> () => if w.is_visible() { hide_overlay(s, w) } else { show_overlay(s, w) };
    pub(crate) hide_overlay(s: &Rc<AppState>, w: &gtk::ApplicationWindow) -> () => {
        s.next_overlay_gen(); w.set_keyboard_mode(KeyboardMode::None); w.set_visible(false); s.next_serial(); s.dismiss_dialog();
        if s.r.cur_secret_id.take().is_some() { s.channels.text_buffer.set_text(""); }
    };
    pub(crate) sync_topbar_from_state(s: &Rc<AppState>) -> () => { s.search_entry.set_placeholder_text(Some(&search_placeholder(s, s.r.view.get()))); s.filter_select.set_selected(*s.filter.borrow() as u32); };
    pub(crate) search_placeholder(s: &AppState, view: AppView) -> String => { let ui = &s.r.config.borrow().ui; if view == AppView::Clipboard { ui.search_placeholder.clone() } else { ui.secrets_search_placeholder.clone() } };
    pub(crate) config_view(v: &str) -> AppView => if matches!(v.trim().to_ascii_lowercase().as_str(), "secrets" | "secret") { AppView::Secrets } else { AppView::Clipboard };
    pub(crate) apply_config_to_window(s: &AppState, w: &gtk::ApplicationWindow, cfg: &AppConfig) -> bool => {
        s.auto_paste.set(cfg.paste.auto_paste); s.paste_delay_ms.set(cfg.paste.paste_delay_ms); *s.paste_method.borrow_mut() = cfg.paste.method.clone();
        s.ocr_enabled.set(cfg.ocr.enabled); *s.ocr_command.borrow_mut() = cfg.ocr.command.clone();
        let (ww, wh) = (cfg.ui.window_width.clamp(320, 3840), cfg.ui.window_height.clamp(240, 2160));
        w.set_default_size(ww, wh); w.set_resizable(cfg.ui.resizable); s.paned.set_position(cfg.ui.sidebar_width.clamp(160, ww.saturating_sub(160)));
        let changed = cfg.ui.preview_default != s.paned.end_child().is_some();
        if changed { s.paned.set_end_child(cfg.ui.preview_default.then_some(&s.preview_shell)); }
        changed
    };
);

pub(crate) fn show_overlay(s: &Rc<AppState>, w: &gtk::ApplicationWindow) {
    let og = s.next_overlay_gen();
    let (reset, focus, dv, df, ds) = {
        let c = &s.r.config.borrow().ui;
        (
            c.reset_on_show,
            c.auto_focus_search,
            config_view(&c.start_view),
            EntryFilter::parse(&c.default_filter),
            SortMode::parse(&c.default_sort),
        )
    };
    let mut needs = false;
    if reset {
        let qc = !s.query.borrow().is_empty();
        needs = s.r.view.get() != dv || qc || *s.filter.borrow() != df || s.r.sort.get() != ds;
        s.r.view.set(dv);
        s.query.borrow_mut().clear();
        *s.filter.borrow_mut() = df;
        s.r.sort.set(ds);
        if qc {
            s.search_entry.set_text("");
        }
    }
    sync_topbar_from_state(s);
    update_mode_controls(s);
    let top = crate::actions::refresh::reset_list_position(s);
    s.next_serial();
    w.set_keyboard_mode(KeyboardMode::Exclusive);
    w.set_visible(true);
    w.present();
    if focus {
        s.search_entry.grab_focus();
    }
    let empty = if s.is_cb() {
        s.entries.borrow().is_empty()
    } else {
        s.secrets.borrow().is_empty()
    };
    if needs || top || empty {
        let st = Rc::clone(s);
        gtk::glib::idle_add_local_once(move || {
            if st.r.overlay_generation.get() == og {
                let res = if top {
                    queue_window(&st, st.next_list_gen(), 0, 0, false, None)
                } else {
                    refresh_entries(&st)
                };
                crate::events::report(&st, "Refresh failed", res);
            }
        });
    }
}

pub(crate) fn build_ui(app: &gtk::Application) -> Result<UiRuntime> {
    let paths = RsclipPaths::discover()?;
    paths.ensure()?;
    let cfg = AppConfig::load(&paths)?;
    let w = crate::events::start_workers(paths.db_path.clone())?;
    crate::style::load_css(&cfg)?;
    let (dv, df, ds) = (
        config_view(&cfg.ui.start_view),
        EntryFilter::parse(&cfg.ui.default_filter),
        SortMode::parse(&cfg.ui.default_sort),
    );
    let window = ui!(gtk::ApplicationWindow::new(app) => set_title(Some("rsclip")), add_css_class("rsclip-window"), set_decorated(false), init_layer_shell(), set_namespace(Some("rsclip")), set_layer(Layer::Overlay), set_keyboard_mode(KeyboardMode::None), set_exclusive_zone(-1));
    for e in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        window.set_anchor(e, false);
    }
    let (root, shell) = (gtk::Overlay::new(), vbox(0, "app-shell"));
    root.set_child(Some(&shell));
    window.set_child(Some(&root));
    let (tb_box, hb, sb, se, fs, cl) = build_topbar("");
    let (list_sc, list, adj) = list::build_panel();
    let (ps, pv, dt, ch) = preview::build_panel();
    let paned = ui!(gtk::Paned::new(gtk::Orientation::Horizontal) => set_wide_handle(true), set_vexpand(true), set_start_child(Some(&list_sc)));
    let (fb_box, ft, ocr) = build_footer(cfg.ui.show_footer_hints);
    pack!(shell; &tb_box, &paned, &fb_box);
    let r = Runtime {
        config: RefCell::new(cfg.clone()),
        view: Cell::new(dv),
        sort: Cell::new(ds),
        ..Runtime::default()
    };
    let state = Rc::new(AppState::new(
        paths.db_path.clone(),
        paths.favicon_icon_dir.clone(),
        w,
        r,
        RefCell::new(df),
        se,
        fs,
        hb,
        sb,
        cl,
        paned,
        list,
        adj,
        ps,
        pv,
        dt,
        ch,
        ft,
        ocr,
    ));
    apply_config_to_window(&state, &window, &cfg);
    sync_topbar_from_state(&state);
    update_mode_controls(&state);
    let weak = Rc::downgrade(&state);
    app.connect_shutdown(move |_| {
        if let Some(st) = weak.upgrade() {
            st.next_serial();
        }
    });
    crate::actions::set_footer(&state, "Loading…");
    crate::notify::install_change_listener(&state, &window, &paths.socket_path)?;
    let _config_monitor = crate::config_reload::install_config_watcher(&state, &window, &paths)?;
    crate::events::connect(&state, &window);
    crate::highlight::warm_languages_while_hidden(&window);
    WidgetExt::realize(&window);
    Ok(UiRuntime {
        state,
        window,
        _config_monitor,
        _hold: app.hold(),
    })
}

pub(crate) fn close_overlay_and_paste(s: &Rc<AppState>, w: &gtk::ApplicationWindow, force: bool) {
    hide_overlay(s, w);
    if !(force || s.auto_paste.get()) {
        return;
    }
    let delay = std::time::Duration::from_millis(s.paste_delay_ms.get());
    let (method, serial, weak) = (
        s.paste_method.borrow().clone(),
        s.r.clipboard_serial.get(),
        Rc::downgrade(s),
    );
    gtk::glib::timeout_add_local_once(delay, move || {
        let Some(st) = weak
            .upgrade()
            .filter(|s| s.r.clipboard_serial.get() == serial)
        else {
            return;
        };
        let proc = rsclip_core::paste::paste_command(&method).and_then(|cmd| {
            let args: Vec<_> = std::iter::once(cmd.get_program())
                .chain(cmd.get_args())
                .collect();
            gio::Subprocess::newv(&args, gio::SubprocessFlags::NONE).map_err(Into::into)
        });
        let p = match proc {
            Ok(p) => p,
            Err(e) => return eprintln!("rsclip: Paste failed: {e:#}"),
        };
        *st.paste_process.borrow_mut() = Some(p.clone());
        let weak = Rc::downgrade(&st);
        gtk::glib::spawn_future_local(async move {
            let res = p.wait_check_future().await;
            if let Some(st) = weak
                .upgrade()
                .filter(|s| s.r.clipboard_serial.get() == serial)
            {
                st.paste_process.borrow_mut().take();
                if let Err(e) = res {
                    eprintln!("rsclip: Paste failed: {e:#}");
                }
            }
        });
    });
}
