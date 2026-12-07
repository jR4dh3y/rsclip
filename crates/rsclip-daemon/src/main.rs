mod favicons;

use std::io::{self, Read};
use std::os::unix::{fs::PermissionsExt, process::CommandExt};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, fs, thread};

use anyhow::{Context, Result, bail, ensure};
use rsclip_core::cli::{
    flag, option_value, parse_list_entries_args, positional_i64, print_entries,
};
use rsclip_core::notify::{
    SHOW_EVENT, TOGGLE_EVENT, notify_changed, notify_favicons_changed, send_ui_command,
};
use rsclip_core::{AppConfig, Database, EntryData, NewEntryData, RsclipPaths, classify_payload};
use tracing::{error, info, warn};

macro_rules! fns {
    ($( $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( fn $f($($a: $t),*) -> $r { $b } )*
    };
}

fns!(
    is_plain_text_mime(m: &str) -> bool => m.split(';').next().is_some_and(|b| b.trim().eq_ignore_ascii_case("text/plain"));
    payload_limit(m: &str, c: &AppConfig) -> Option<usize> => { let n = if m.starts_with("image/") { c.history.max_image_bytes } else { c.history.max_text_bytes }; (n > 0).then_some(n) };
    refresh_favicon_paths(paths: &RsclipPaths) -> Result<usize> => { let doms = Database::open(&paths.db_path)?.list_link_domains()?; rsclip_core::favicons::clear_cache(paths)?; for d in &doms { rsclip_core::favicons::enqueue_domain(paths, d)?; } Ok(doms.len()) };
    process_one_favicon_job(paths: &RsclipPaths) -> Result<()> => {
        let Ok(rd) = fs::read_dir(&paths.favicon_queue_dir) else { return Ok(()) };
        let mut entries: Vec<_> = rd.filter_map(Result::ok).map(|e| e.path()).filter(|p| p.extension() == Some("json".as_ref())).collect();
        entries.sort();
        let Some(q) = entries.into_iter().next() else { return Ok(()) };
        if let Ok(dom) = favicons::read_queue_domain(&q) && rsclip_core::favicons::should_enqueue(paths, &dom) {
            match favicons::fetch_and_cache_domain(paths, &dom) { Ok(()) => notify_favicons_changed(paths), Err(err) => warn!("favicon fetch failed for {dom}: {err:#}") }
        }
        fs::remove_file(&q).with_context(|| format!("removing {}", q.display()))
    };
);

fn main() -> Result<()> {
    let f = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "rsclipd=info".into());
    tracing_subscriber::fmt().with_env_filter(f).init();
    let args: Vec<_> = env::args().skip(1).collect();
    let (r, p) = (args.get(1..).unwrap_or(&[]), RsclipPaths::discover()?);
    match args.first().map(String::as_str) {
        Some("store") => run_store(&p, r),
        Some("watch") | None => run_watchers(&p),
        Some("list") => {
            let (a, db) = (parse_list_entries_args(r), Database::open(&p.db_path)?);
            print_entries(
                &db.list_entries(a.query, a.filter, a.sort, a.limit)?,
                a.json,
            )
        }
        Some(cmd @ ("pin" | "delete" | "paste" | "ocr")) => {
            let (id, db) = (
                positional_i64(r, 0, "entry id")?,
                Database::open(&p.db_path)?,
            );
            match cmd {
                "pin" => db.set_pinned(id, !flag(r, "--off"))?,
                "delete" => db.delete_entry(id)?,
                "paste" => {
                    let c = AppConfig::load(&p)?.paste;
                    let d = option_value(r, "--delay-ms")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(c.paste_delay_ms);
                    let e = db
                        .get_entry(id)?
                        .with_context(|| format!("entry {id} not found"))?;
                    rsclip_core::paste::paste_entry_with_method(
                        &e,
                        c.auto_paste && !flag(r, "--copy-only"),
                        d,
                        &c.method,
                    )?;
                    db.touch_used(id)?;
                }
                _ => {
                    let o = AppConfig::load(&p)?.ocr;
                    ensure!(o.enabled, "OCR is disabled in config");
                    let lang = option_value(r, "--lang").unwrap_or(&o.default_language);
                    let e = db
                        .get_entry(id)?
                        .with_context(|| format!("entry {id} not found"))?;
                    let EntryData::Image { file_path, .. } = &e.data else {
                        bail!("entry is not an image")
                    };
                    let text = rsclip_core::ocr::run_tesseract_with_options(
                        file_path,
                        lang,
                        &o.command,
                        o.timeout_seconds,
                    )?;
                    db.save_ocr_result(id, lang, &text)?;
                    println!("{text}");
                }
            }
            notify_changed(&p);
            Ok(())
        }
        Some("favicons") => {
            p.ensure()?;
            match r.first().map(String::as_str) {
                Some("clear") => {
                    rsclip_core::favicons::clear_cache(&p)?;
                    println!("cleared favicon cache");
                }
                Some("refresh") => println!(
                    "queued favicon refresh for {} domains",
                    refresh_favicon_paths(&p)?
                ),
                Some(c) => bail!("unknown favicons command: {c}"),
                None => bail!("missing favicons command"),
            }
            notify_favicons_changed(&p);
            Ok(())
        }
        Some(cmd @ ("toggle" | "show")) => {
            if send_ui_command(
                &p,
                if cmd == "toggle" {
                    TOGGLE_EVENT
                } else {
                    SHOW_EVENT
                },
            ) {
                return Ok(());
            }
            let exe = env::current_exe()
                .ok()
                .and_then(|e| Some(e.parent()?.join("rsclip")))
                .filter(|x| x.is_file());
            bail!(
                "starting rsclip {cmd}: {}",
                Command::new(exe.unwrap_or_else(|| "rsclip".into()))
                    .arg(cmd)
                    .exec()
            )
        }
        Some("help" | "--help" | "-h") => {
            println!(
                r#"rsclipd

Commands:
  watch                              Start wl-paste watchers
  toggle                             Toggle the clipboard UI (fastest hotkey command)
  show                               Show the clipboard UI
  store --mime text/plain            Store stdin as a clipboard entry
  list [--json] [--query <q>] [--filter <filter>] [--sort <sort>] [--limit <n>]
                                      List history (filter: all|text|images|files|links|colors|pinned;
                                      sort: default|recent|oldest|type|most-used)
  pin <id> [--off]                   Pin or unpin an entry
  delete <id>                        Soft-delete an entry
  paste <id> [--copy-only] [--delay-ms <ms>]
                                      Restore an entry and optionally paste
  ocr <id> [--lang <lang>]           Run configured OCR for an image entry
  favicons clear                     Clear cached favicons and failed-domain records
  favicons refresh                   Clear and queue favicons for stored link domains
"#
            );
            Ok(())
        }
        Some(cmd) => bail!("unknown command: {cmd}"),
    }
}

fn run_store(paths: &RsclipPaths, args: &[String]) -> Result<()> {
    let (mime, cfg) = (
        option_value(args, "--mime").unwrap_or("text/plain"),
        AppConfig::load(paths)?,
    );
    let lim = payload_limit(mime, &cfg);
    let mut payload = Vec::new();
    io::stdin()
        .take(lim.map_or(u64::MAX, |n| (n as u64).saturating_add(1)))
        .read_to_end(&mut payload)
        .context("reading stdin")?;
    if payload.is_empty() || lim.is_some_and(|n| payload.len() > n) {
        return Ok(());
    }
    let db = Database::open(&paths.db_path)?;
    if is_plain_text_mime(mime)
        && let Ok(text) = std::str::from_utf8(&payload)
    {
        let dup_file = rsclip_core::files::normalize_path_or_uri_list(text)
            .is_some_and(|n| db.has_recent_file_uri_list(&n, 5).unwrap_or(false));
        if dup_file || db.has_active_secret_value(text)? {
            return Ok(());
        }
    }
    let hash = rsclip_core::storage::content_hash(&payload);
    let ehash = if cfg.history.dedupe {
        hash.clone()
    } else {
        let ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        format!("{hash}-{}-{ns}", std::process::id())
    };
    let mut entry = classify_payload(mime, ehash, &payload)?;
    let mut img_path = None;
    if mime.starts_with("image/") {
        let fp = rsclip_core::storage::store_image(paths, &hash, mime, &payload)?
            .to_string_lossy()
            .into_owned();
        if let NewEntryData::Image { file_path, .. } = &mut entry.data {
            *file_path = Some(fp.clone());
        }
        img_path = Some(fp);
    }
    let id = db.upsert_entry(&entry)?;
    if cfg.history.cleanup_unpinned_after_days > 0 {
        let _ = db.delete_unpinned_older_than_days(cfg.history.cleanup_unpinned_after_days)?;
    }
    if cfg.links.favicon_cache
        && let NewEntryData::Link { domain, .. } = &entry.data
    {
        rsclip_core::favicons::enqueue_domain(paths, domain)?;
    }
    notify_changed(paths);
    if cfg.ocr.enabled
        && cfg.ocr.auto_index
        && let Some(fp) = img_path
    {
        let o = &cfg.ocr;
        match rsclip_core::ocr::run_tesseract_with_options(
            &fp,
            &o.default_language,
            &o.command,
            o.timeout_seconds,
        ) {
            Ok(text) => {
                db.save_ocr_result(id, &o.default_language, &text)?;
                notify_changed(paths);
            }
            Err(err) => warn!("auto OCR failed for entry {id}: {err:#}"),
        }
    }
    println!("{id}");
    Ok(())
}

fn run_watchers(paths: &RsclipPaths) -> Result<()> {
    let has_wl = env::var_os("PATH").is_some_and(|ps| {
        env::split_paths(&ps).any(|d| {
            d.join("wl-paste")
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    });
    ensure!(has_wl, "wl-paste is required but was not found in PATH");
    let sock = std::path::PathBuf::from(
        env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?,
    )
    .join(env::var_os("WAYLAND_DISPLAY").context("WAYLAND_DISPLAY is not set")?);
    ensure!(
        sock.exists(),
        "Wayland socket {} does not exist",
        sock.display()
    );
    paths.ensure()?;
    if AppConfig::load(paths)?.links.favicon_cache {
        let p = paths.clone();
        thread::spawn(move || {
            loop {
                if let Err(err) = process_one_favicon_job(&p) {
                    warn!("favicon worker failed: {err:#}");
                }
                thread::sleep(Duration::from_secs(2));
            }
        });
    }
    info!("starting rsclip clipboard watchers");
    let mut ws = [
        Watcher("files", "text/uri-list", "text/uri-list", None),
        Watcher("text", "text", "text/plain", None),
        Watcher("image", "image/png", "image/png", None),
    ];
    loop {
        for w in &mut ws {
            w.ensure_running()?;
        }
        thread::sleep(Duration::from_secs(1));
    }
}

struct Watcher(&'static str, &'static str, &'static str, Option<Child>);
impl Watcher {
    fn ensure_running(&mut self) -> Result<()> {
        if let Some(c) = self.3.as_mut() {
            let Some(st) = c.try_wait()? else {
                return Ok(());
            };
            warn!("{} watcher exited with {st}", self.0);
        }
        let exe = env::current_exe().context("finding current executable")?;
        let mut cmd = Command::new("wl-paste");
        cmd.args(["--type", self.1, "--watch"])
            .arg(exe)
            .args(["store", "--mime", self.2]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        self.3 = Some(
            cmd.spawn()
                .with_context(|| format!("spawning {} watcher", self.0))?,
        );
        info!("started {} watcher", self.0);
        Ok(())
    }
}
impl Drop for Watcher {
    fn drop(&mut self) {
        if let Some(c) = self.3.as_mut() {
            if let Err(err) = c.kill() {
                error!("failed to stop {} watcher: {err}", self.0);
            }
            let _ = c.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_secret_mime_skip_and_favicon_refresh() {
        let mut cfg = AppConfig::default();
        (cfg.history.max_text_bytes, cfg.history.max_image_bytes) = (0, 0);
        assert_eq!(
            (
                payload_limit("text/plain", &cfg),
                payload_limit("image/png", &cfg)
            ),
            (None, None)
        );
        (cfg.history.max_text_bytes, cfg.history.max_image_bytes) = (1024, 2048);
        assert_eq!(
            (
                payload_limit("text/plain", &cfg),
                payload_limit("image/png", &cfg)
            ),
            (Some(1024), Some(2048))
        );
        let u = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let r = env::temp_dir().join(format!("rsclip-daemon-cmd-{}-{u}", std::process::id()));
        let paths = RsclipPaths {
            config_dir: r.join("c"),
            state_dir: r.join("s"),
            data_dir: r.join("d"),
            db_path: r.join("s/rsclip.db"),
            image_dir: r.join("d/i"),
            thumb_dir: r.join("d/t"),
            ocr_dir: r.join("d/o"),
            favicon_dir: r.join("d/f"),
            favicon_icon_dir: r.join("d/f/i"),
            favicon_queue_dir: r.join("d/f/q"),
            favicon_miss_dir: r.join("d/f/m"),
            log_path: r.join("s/l"),
            socket_path: r.join("sock"),
        };
        paths.ensure().unwrap();
        let db = Database::open(&paths.db_path).unwrap();
        db.save_secret(None, "tok", "secret-val").unwrap();
        assert!(
            is_plain_text_mime("text/plain")
                && is_plain_text_mime("text/plain;charset=utf-8")
                && !is_plain_text_mime("image/png")
        );
        assert!(db.has_active_secret_value("secret-val").unwrap());
        for (h, url, dom) in [
            ("h1", "https://github.com/a", "github.com"),
            ("h2", "https://docs.rs/b", "docs.rs"),
        ] {
            let mut e = rsclip_core::NewEntry::new(h.into(), "text/plain".into(), dom.into());
            e.data = NewEntryData::Link {
                url: url.into(),
                domain: dom.into(),
                icon: "globe".into(),
            };
            db.upsert_entry(&e).unwrap();
        }
        assert_eq!(refresh_favicon_paths(&paths).unwrap(), 2);
        let _ = fs::remove_dir_all(&r);
    }
}
