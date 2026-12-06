use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use anyhow::{Context, Result};
use gio::prelude::*;
use gtk4::{self as gtk, prelude::*};
use rsclip_core::{AppConfig, RsclipPaths};

use crate::actions::{
    refresh::{refresh_entries, rerender_current_list},
    set_footer,
};
use crate::state::AppState;

crate::state::crate_struct!(ConfigWatcher;
    state: Rc<AppState>; window: gtk::ApplicationWindow; paths: RsclipPaths;
    pending: RefCell<Option<gtk::glib::SourceId>>; known: RefCell<Vec<PathBuf>>;
    monitors: RefCell<Vec<gio::FileMonitor>>);

macro_rules! fns {
    ($( $vis:vis $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( $vis fn $f($($a: $t),*) -> $r { $b } )*
    };
}

fns!(
    pub(crate) install_config_watcher(s: &Rc<AppState>, w: &gtk::ApplicationWindow, paths: &RsclipPaths) -> Result<Rc<ConfigWatcher>> => {
        let deps = AppConfig::dependencies(paths);
        let ctx = Rc::new(ConfigWatcher { state: Rc::clone(s), window: w.clone(), paths: paths.clone(), pending: RefCell::default(), known: RefCell::new(deps.clone()), monitors: RefCell::default() });
        *ctx.monitors.borrow_mut() = create_monitors(&ctx, &deps)?;
        Ok(ctx)
    };
    create_monitors(ctx: &Rc<ConfigWatcher>, deps: &[PathBuf]) -> Result<Vec<gio::FileMonitor>> => {
        use gio::FileMonitorEvent as E;
        let mut out = Vec::new();
        for dir in watch_directories(&ctx.paths.config_dir, deps) {
            let mon = gio::File::for_path(&dir).monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE).with_context(|| format!("watching config directory {}", dir.display()))?;
            mon.set_rate_limit(100);
            let c = Rc::clone(ctx);
            mon.connect_changed(move |_, file, other, ev| {
                let ok = !matches!(ev, E::AttributeChanged | E::PreUnmount | E::Unmounted);
                let (cfg, dir, k) = (c.paths.config_path(), &c.paths.config_dir, c.known.borrow());
                let hit = file_matches(file, &cfg, dir, &k) || other.is_some_and(|f| file_matches(f, &cfg, dir, &k));
                drop(k);
                if !ok || !hit { return; }
                if let Some(id) = c.pending.borrow_mut().take() { id.remove(); }
                let c2 = Rc::clone(&c);
                *c.pending.borrow_mut() = Some(gtk::glib::timeout_add_local_once(Duration::from_millis(120), move || {
                    let _ = c2.pending.borrow_mut().take();
                    let res = reload_config(&c2.state, &c2.window, &c2.paths);
                    let deps = AppConfig::dependencies(&c2.paths);
                    *c2.known.borrow_mut() = deps.clone();
                    if let Ok(upd) = create_monitors(&c2, &deps) { *c2.monitors.borrow_mut() = upd; }
                    if let Err(err) = res { let msg = format!("Config reload failed: {err:#}"); set_footer(&c2.state, &msg); tracing::warn!("{msg}"); }
                }));
            });
            out.push(mon);
        }
        Ok(out)
    };
    reload_config(s: &Rc<AppState>, w: &gtk::ApplicationWindow, paths: &RsclipPaths) -> Result<()> => {
        use rsclip_core::models::{EntryFilter, SortMode};
        let cfg = AppConfig::load(paths)?;
        crate::style::load_css(&cfg)?;
        let (mut refresh, mut rerender) = (false, false);
        {
            let old = s.r.config.borrow();
            refresh |= old.history.max_entries != cfg.history.max_entries;
            rerender |= old.ocr.enabled != cfg.ocr.enabled || old.ui.show_footer_hints != cfg.ui.show_footer_hints;
            let (of, nf) = (EntryFilter::parse(&old.ui.default_filter), EntryFilter::parse(&cfg.ui.default_filter));
            let (os, ns) = (SortMode::parse(&old.ui.default_sort), SortMode::parse(&cfg.ui.default_sort));
            if *s.filter.borrow() == of { *s.filter.borrow_mut() = nf; refresh |= of != nf; }
            if s.r.sort.get() == os { s.r.sort.set(ns); refresh |= os != ns; }
        }
        rerender |= crate::window::apply_config_to_window(s, w, &cfg);
        *s.r.config.borrow_mut() = cfg;
        crate::window::sync_topbar_from_state(s);
        if w.is_visible() { if refresh { refresh_entries(s)?; } else if rerender { rerender_current_list(s); } }
        Ok(())
    };
    pub(crate) file_matches(file: &gio::File, cfg: &Path, dir: &Path, deps: &[PathBuf]) -> bool => {
        let Some(p) = file.path() else { return false };
        p == cfg || deps.iter().any(|d| d == &p || d.starts_with(&p)) || p.canonicalize().ok().is_some_and(|c| deps.iter().any(|d| d == &c)) || (p.extension().is_some_and(|e| e == "toml") && p.starts_with(dir))
    };
    pub(crate) watch_directories(cfg_dir: &Path, deps: &[PathBuf]) -> Vec<PathBuf> => {
        let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let mut dirs = vec![canon(cfg_dir)];
        for d in deps.iter().filter_map(|p| p.ancestors().skip(1).find(|d| d.is_dir())).map(canon) { if !dirs.contains(&d) { dirs.push(d); } }
        dirs
    };
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watcher_matches_missing_includes_and_existing_parents() {
        let dir = std::env::temp_dir().join("rsclip-config-test");
        let (cfg, dep) = (dir.join("config.toml"), dir.join("themes/theme.conf"));
        assert!(file_matches(
            &gio::File::for_path(dep.parent().unwrap()),
            &cfg,
            &dir,
            std::slice::from_ref(&dep)
        ));
        assert!(file_matches(
            &gio::File::for_path(&dep),
            &cfg,
            &dir,
            std::slice::from_ref(&dep)
        ));
        let (tmp, cwd) = (std::env::temp_dir(), std::env::current_dir().unwrap());
        let w = watch_directories(
            &tmp,
            &[tmp.join("missing/a.conf"), cwd.join("missing/b.toml")],
        );
        assert!(
            w.contains(&tmp.canonicalize().unwrap()) && w.contains(&cwd.canonicalize().unwrap())
        );
    }
}
