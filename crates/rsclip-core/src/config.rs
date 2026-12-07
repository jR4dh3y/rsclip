use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::{fs, io::ErrorKind};

use anyhow::{Context, Result, bail};
use directories::ProjectDirs;
use serde::Deserialize;
use toml::Value as V;

macro_rules! path_struct {
    ($name:ident; dirs: $( $d:ident )* ; files: $( $f:ident )*) => {
        #[derive(Clone, Debug)]
        pub struct $name { $( pub $d: PathBuf, )* $( pub $f: PathBuf, )* }
        impl $name {
            pub fn ensure(&self) -> Result<()> {
                for d in [ $( &self.$d, )* ] { fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?; }
                Ok(())
            }
            pub fn config_path(&self) -> PathBuf { self.config_dir.join("config.toml") }
        }
    };
}
macro_rules! cfg_struct {
    ($name:ident; $( $f:ident : $t:ty = $d:expr );* $(;)?) => {
        #[derive(Clone, Debug, Deserialize)]
        #[serde(default)]
        pub struct $name { $( pub $f: $t, )* }
        impl Default for $name { fn default() -> Self { Self { $( $f: $d, )* } } }
    };
}
macro_rules! opt_strings {
    ($name:ident: $( $f:ident )*) => {
        #[derive(Clone, Debug, Default, Deserialize)]
        pub struct $name { $( pub $f: Option<String>, )* }
    };
}

path_struct!(RsclipPaths;
    dirs: config_dir state_dir data_dir image_dir thumb_dir ocr_dir favicon_dir favicon_icon_dir favicon_queue_dir favicon_miss_dir;
    files: db_path log_path socket_path);
cfg_struct!(AppConfig; history: HistoryConfig = Default::default(); paste: PasteConfig = Default::default(); ocr: OcrConfig = Default::default(); ui: UiConfig = Default::default(); links: LinksConfig = Default::default());
cfg_struct!(HistoryConfig; max_entries: usize = 2000; max_text_bytes: usize = 1024 * 1024; max_image_bytes: usize = 10 * 1024 * 1024; dedupe: bool = true; cleanup_unpinned_after_days: u32 = 0);
cfg_struct!(PasteConfig; auto_paste: bool = true; paste_delay_ms: u64 = 140; method: String = "wtype".into());
cfg_struct!(OcrConfig; enabled: bool = true; command: String = "tesseract".into(); default_language: String = "eng".into(); timeout_seconds: u64 = 20; auto_index: bool = false);
cfg_struct!(LinksConfig; favicon_cache: bool = false);
cfg_struct!(UiConfig;
    theme: String = "nonchalant-dark".into(); window_width: i32 = 760; window_height: i32 = 480;
    background_opacity: Option<f32> = None; resizable: bool = false; preview_default: bool = true;
    sidebar_width: i32 = 290; show_footer_hints: bool = true; reset_on_show: bool = true;
    auto_focus_search: bool = true; start_view: String = "clipboard".into();
    default_filter: String = "all".into(); default_sort: String = "default".into();
    search_placeholder: String = "Search clipboard...".into();
    secrets_search_placeholder: String = "Search secrets by name...".into();
    colors: UiColors = UiColors::default());
opt_strings!(UiColors: shell_bg shell_border surface surface_subtle surface_overlay preview_bg preview_text_bg scrim_bg text text_strong text_muted text_selected_muted border border_subtle border_preview border_dialog hover_bg selected_bg accent accent_hover accent_text destructive destructive_border destructive_text);

impl RsclipPaths {
    pub fn discover() -> Result<Self> {
        let p = ProjectDirs::from("", "", "rsclip").context("could not resolve XDG directories")?;
        let rt = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
        let (cfg, st, data) = (
            p.config_dir().to_path_buf(),
            p.state_dir().unwrap_or(p.data_local_dir()).to_path_buf(),
            p.data_dir().to_path_buf(),
        );
        let fav = data.join("favicons");
        Ok(Self {
            db_path: st.join("rsclip.db"),
            log_path: st.join("rsclip.log"),
            socket_path: rt.join("rsclip.sock"),
            image_dir: data.join("images"),
            thumb_dir: data.join("thumbs"),
            ocr_dir: data.join("ocr"),
            favicon_icon_dir: fav.join("icons"),
            favicon_queue_dir: fav.join("queue"),
            favicon_miss_dir: fav.join("misses"),
            config_dir: cfg,
            state_dir: st,
            data_dir: data,
            favicon_dir: fav,
        })
    }
}

const MAX_INCLUDE_DEPTH: usize = 16;

impl AppConfig {
    pub fn load(paths: &RsclipPaths) -> Result<Self> {
        let p = paths.config_path();
        match walk(&p, 0, &mut Vec::new(), &mut HashMap::new(), None)? {
            None => Ok(Self::default()),
            Some(v) => v
                .try_into()
                .with_context(|| format!("parsing {}", p.display())),
        }
    }
    pub fn dependencies(paths: &RsclipPaths) -> Vec<PathBuf> {
        let mut deps = Vec::new();
        let _ = walk(
            &paths.config_path(),
            0,
            &mut Vec::new(),
            &mut HashMap::new(),
            Some(&mut deps),
        );
        deps
    }
}

fn walk(
    path: &Path,
    depth: usize,
    stack: &mut Vec<PathBuf>,
    memo: &mut HashMap<PathBuf, V>,
    mut deps: Option<&mut Vec<PathBuf>>,
) -> Result<Option<V>> {
    let strict = deps.is_none();
    let fail = |m: String| if strict { bail!("{m}") } else { Ok(None) };
    if depth > MAX_INCLUDE_DEPTH {
        return fail(format!(
            "include depth exceeds {MAX_INCLUDE_DEPTH}: {}",
            path.display()
        ));
    }
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if stack.contains(&canon) {
        return fail(format!("cyclic config include: {}", path.display()));
    }
    if let Some(out) = deps.as_deref_mut()
        && !out.contains(&canon)
    {
        out.push(canon.clone());
    }
    let lex = path.to_path_buf();
    if let Some(c) = memo.get(&lex) {
        return Ok(Some(c.clone()));
    }
    let raw = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) if !strict || (e.kind() == ErrorKind::NotFound && depth == 0) => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    stack.push(canon);
    let res = (|| -> Result<V> {
        let empty = || V::Table(Default::default());
        let mut val = if raw.trim().is_empty() {
            empty()
        } else {
            match toml::from_str(&raw) {
                Ok(v) => v,
                Err(_) if !strict => return Ok(empty()),
                Err(e) => return Err(e).with_context(|| format!("parsing {}", path.display())),
            }
        };
        let mut merged = empty();
        let incs: Vec<String> = match val.as_table_mut().and_then(|t| t.remove("include")) {
            None => Vec::new(),
            Some(V::String(s)) => vec![s],
            Some(V::Array(a)) => a
                .into_iter()
                .enumerate()
                .filter_map(|(i, x)| match x {
                    V::String(s) => Some(Ok(s)),
                    _ if !strict => None,
                    o => Some(Err(anyhow::anyhow!(
                        "include[{i}] in {} must be a string, got {}",
                        path.display(),
                        o.type_str()
                    ))),
                })
                .collect::<Result<_>>()?,
            Some(_) if !strict => Vec::new(),
            Some(o) => bail!(
                "`include` in {} must be a string or list of strings, got {}",
                path.display(),
                o.type_str()
            ),
        };
        let base = path.parent().unwrap_or_else(|| Path::new("."));
        for inc in incs {
            let p = PathBuf::from(inc);
            let p = if p.is_absolute() { p } else { base.join(p) };
            match walk(&p, depth + 1, stack, memo, deps.as_deref_mut())? {
                Some(v) => deep_merge(&mut merged, v),
                None if !strict => {}
                None => bail!("included config not found: {}", p.display()),
            }
        }
        deep_merge(&mut merged, val);
        Ok(merged)
    })();
    stack.pop();
    let merged = res?;
    memo.insert(lex, merged.clone());
    Ok(Some(merged))
}

fn deep_merge(base: &mut V, overlay: V) {
    match (base, overlay) {
        (V::Table(bt), V::Table(ot)) => {
            for (k, v) in ot {
                if let Some(bv) = bt.get_mut(&k) {
                    deep_merge(bv, v);
                } else {
                    bt.insert(k, v);
                }
            }
        }
        (b, o) => *b = o,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_paths(name: &str) -> RsclipPaths {
        let u = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let r = std::env::temp_dir().join(format!("rsclip-cfg-{name}-{}-{u}", std::process::id()));
        RsclipPaths {
            config_dir: r.join("config"),
            state_dir: r.join("state"),
            data_dir: r.join("data"),
            db_path: r.join("state/rsclip.db"),
            image_dir: r.join("data/images"),
            thumb_dir: r.join("data/thumbs"),
            ocr_dir: r.join("data/ocr"),
            favicon_dir: r.join("data/favicons"),
            favicon_icon_dir: r.join("data/favicons/icons"),
            favicon_queue_dir: r.join("data/favicons/queue"),
            favicon_miss_dir: r.join("data/favicons/misses"),
            log_path: r.join("state/rsclip.log"),
            socket_path: r.join("rsclip.sock"),
        }
    }

    #[test]
    fn defaults_and_overrides_load_cleanly() {
        let d = AppConfig::load(&test_paths("missing")).unwrap();
        assert_eq!(
            (
                d.history.max_entries,
                d.history.max_text_bytes,
                d.history.max_image_bytes
            ),
            (2000, 1024 * 1024, 10 * 1024 * 1024)
        );
        assert!(d.history.dedupe && d.paste.auto_paste && !d.links.favicon_cache);
        let p = test_paths("full");
        fs::create_dir_all(&p.config_dir).unwrap();
        fs::write(p.config_path(), "[history]\nmax_text_bytes = 0\nmax_image_bytes = 0\n[links]\nfavicon_cache = true\n[ui]\nbackground_opacity = 0.82\n[ui.colors]\naccent = \"#ff00aa\"\n").unwrap();
        let c = AppConfig::load(&p).unwrap();
        assert_eq!(
            (
                c.history.max_text_bytes,
                c.history.max_image_bytes,
                c.links.favicon_cache,
                c.ui.background_opacity
            ),
            (0, 0, true, Some(0.82))
        );
        assert_eq!(c.ui.colors.accent.as_deref(), Some("#ff00aa"));
    }

    #[test]
    fn includes_precedence_cycles_symlinks_and_errors() {
        let p = test_paths("inc");
        fs::create_dir_all(p.config_dir.join("themes")).unwrap();
        fs::write(
            p.config_dir.join("themes/a.toml"),
            "[ui]\ntheme = \"a\"\n[ui.colors]\naccent = \"#111111\"\ntext = \"#222222\"\n",
        )
        .unwrap();
        fs::write(
            p.config_dir.join("themes/b.toml"),
            "include = \"a.toml\"\n[ui]\ntheme = \"b\"\n[ui.colors]\naccent = \"#333333\"\n",
        )
        .unwrap();
        fs::write(
            p.config_path(),
            "include = \"themes/b.toml\"\n[ui.colors]\naccent = \"#00ff00\"\n",
        )
        .unwrap();
        let c = AppConfig::load(&p).unwrap();
        assert_eq!(
            (
                c.ui.theme.as_str(),
                c.ui.colors.accent.as_deref(),
                c.ui.colors.text.as_deref()
            ),
            ("b", Some("#00ff00"), Some("#222222"))
        );
        assert_eq!(AppConfig::dependencies(&p).len(), 3);
        let pc = test_paths("cyc");
        fs::create_dir_all(&pc.config_dir).unwrap();
        fs::write(pc.config_path(), "include = \"b.toml\"\n").unwrap();
        fs::write(pc.config_dir.join("b.toml"), "include = \"config.toml\"\n").unwrap();
        assert!(format!("{:#}", AppConfig::load(&pc).unwrap_err()).contains("cyclic"));
        fs::write(pc.config_path(), "include = 42\n").unwrap();
        assert!(format!("{:#}", AppConfig::load(&pc).unwrap_err()).contains("include"));
        fs::write(pc.config_path(), "include = \"nope.toml\"\n").unwrap();
        assert!(format!("{:#}", AppConfig::load(&pc).unwrap_err()).contains("nope.toml"));
    }

    #[cfg(unix)]
    #[test]
    fn dependencies_traverse_each_symlink_alias() {
        let p = test_paths("sym");
        fs::create_dir_all(p.config_dir.join("sub")).unwrap();
        fs::write(
            p.config_dir.join("shared.toml"),
            "include = \"base.conf\"\n",
        )
        .unwrap();
        fs::write(
            p.config_dir.join("sub/base.conf"),
            "[ui]\ntheme = \"sub\"\n",
        )
        .unwrap();
        fs::write(p.config_dir.join("base.conf"), "[ui]\ntheme = \"root\"\n").unwrap();
        std::os::unix::fs::symlink(
            p.config_dir.join("shared.toml"),
            p.config_dir.join("sub/alias.toml"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            p.config_dir.join("shared.toml"),
            p.config_dir.join("alias.toml"),
        )
        .unwrap();
        fs::write(
            p.config_path(),
            "include = [\"sub/alias.toml\", \"alias.toml\"]\n",
        )
        .unwrap();
        let deps = AppConfig::dependencies(&p);
        assert!(
            deps.contains(&p.config_dir.join("base.conf"))
                && deps.contains(&p.config_dir.join("sub/base.conf"))
        );
    }
}
