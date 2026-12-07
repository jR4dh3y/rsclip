pub mod classify;
pub mod cli;
pub mod colors;
pub mod config;
pub mod db;
pub mod files;
pub mod models;
pub mod paste;
pub mod syntax;

pub use classify::classify_payload;
pub use config::{
    AppConfig, HistoryConfig, LinksConfig, OcrConfig, PasteConfig, RsclipPaths, UiColors, UiConfig,
};
pub use db::Database;
pub use models::{ClipboardEntry, EntryData, EntryKind, NewEntry, NewEntryData};

macro_rules! pub_fns {
    ($( $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( pub fn $f($($a: $t),*) -> $r { $b } )*
    };
}

pub mod notify {
    use crate::config::RsclipPaths;
    use std::os::unix::net::UnixDatagram;
    pub const CHANGE_EVENT: &[u8] = b"changed";
    pub const FAVICON_EVENT: &[u8] = b"favicons";
    pub const TOGGLE_EVENT: &[u8] = b"toggle";
    pub const SHOW_EVENT: &[u8] = b"show";
    pub_fns!(
        send_ui_command(p: &RsclipPaths, ev: &[u8]) -> bool => UnixDatagram::unbound().and_then(|s| s.send_to(ev, &p.socket_path)).is_ok();
        notify_changed(p: &RsclipPaths) -> () => { let _ = send_ui_command(p, CHANGE_EVENT); };
        notify_favicons_changed(p: &RsclipPaths) -> () => { let _ = send_ui_command(p, FAVICON_EVENT); };
    );
}

pub mod secrets {
    use crate::models::{ClipboardEntry, EntryData as D};
    pub_fns!(
        secret_value_from_entry(e: &ClipboardEntry) -> Option<String> => match &e.data {
            D::Image { ocr_text, .. } => ocr_text.as_deref(),
            D::Color { .. } | D::File { .. } => return None,
            D::Link { url, .. } => return Some(url.clone()),
            D::Text | D::Unknown => e.text_content.as_deref().or(e.preview_text.as_deref()),
        }.filter(|v| !v.trim().is_empty()).map(ToOwned::to_owned);
        summary_may_hold_secret(e: &ClipboardEntry) -> bool => match &e.data {
            D::Image { ocr_text, .. } => ocr_text.is_some(),
            D::Color { .. } | D::File { .. } => false,
            D::Link { .. } | D::Text | D::Unknown => true,
        };
        default_secret_alias(e: &ClipboardEntry) -> String => if matches!(&e.data, D::Image { ocr_text: Some(t), .. } if !t.trim().is_empty()) { "OCR text".into() } else if e.title.trim().is_empty() { "Untitled secret".into() } else { e.title.clone() };
        normalize_secret_alias(a: &str) -> &str => { let n = a.trim(); if n.is_empty() { "Untitled secret" } else { n } };
    );
}

pub mod storage {
    use crate::config::RsclipPaths;
    use anyhow::{Context, Result};
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
    };
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    pub_fns!(
        content_hash(b: &[u8]) -> String => blake3::hash(b).to_hex().to_string();
        write_atomic(path: &Path, payload: &[u8]) -> Result<()> => {
            if let Some(d) = path.parent() { fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?; }
            let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), TMP_SEQ.fetch_add(1, Ordering::Relaxed)));
            fs::write(&tmp, payload).with_context(|| format!("writing {}", tmp.display()))?;
            if let Err(err) = fs::rename(&tmp, path) { let _ = fs::remove_file(&tmp); if !path.exists() { return Err(err).with_context(|| format!("renaming {}", path.display())); } }
            Ok(())
        };
        store_image(p: &RsclipPaths, hash: &str, mime: &str, data: &[u8]) -> Result<PathBuf> => {
            let ext = match mime { "image/png" => "png", "image/jpeg" => "jpg", "image/webp" => "webp", "image/gif" => "gif", "image/bmp" => "bmp", _ => "bin" };
            let path = p.image_dir.join(format!("{hash}.{ext}"));
            if !path.exists() { write_atomic(&path, data)?; }
            Ok(path)
        };
    );
}

pub mod favicons {
    use crate::config::RsclipPaths;
    use anyhow::Result;
    use std::{fs, io::ErrorKind, path::PathBuf};
    pub_fns!(
        domain_cache_key(d: &str) -> String => blake3::hash(d.as_bytes()).to_hex().to_string();
        icon_path(p: &RsclipPaths, d: &str) -> PathBuf => p.favicon_icon_dir.join(format!("{}.png", domain_cache_key(d)));
        miss_path(p: &RsclipPaths, d: &str) -> PathBuf => p.favicon_miss_dir.join(format!("{}.miss", domain_cache_key(d)));
        queue_path(p: &RsclipPaths, d: &str) -> PathBuf => p.favicon_queue_dir.join(format!("{}.json", domain_cache_key(d)));
        should_enqueue(p: &RsclipPaths, d: &str) -> bool => !icon_path(p, d).exists() && !miss_path(p, d).exists();
        enqueue_domain(p: &RsclipPaths, d: &str) -> Result<()> => { let q = queue_path(p, d); if !should_enqueue(p, d) || q.exists() { return Ok(()); } crate::storage::write_atomic(&q, serde_json::json!({ "domain": d }).to_string().as_bytes()) };
        clear_cache(p: &RsclipPaths) -> Result<()> => { for d in [&p.favicon_icon_dir, &p.favicon_miss_dir, &p.favicon_queue_dir] { if let Err(e) = fs::remove_dir_all(d) && e.kind() != ErrorKind::NotFound { return Err(e.into()); } fs::create_dir_all(d)?; } Ok(()) };
    );
}

pub mod links {
    use url::Url;
    #[derive(Clone, Debug, Eq, PartialEq)]
    pub struct LinkInfo {
        pub url: String,
        pub domain: String,
        pub icon: String,
    }
    const MAP: &str = "github.com:github gitlab.com:gitlab linkedin.com:linkedin youtube.com:youtube youtu.be:youtube x.com:x-twitter twitter.com:x-twitter reddit.com:reddit instagram.com:instagram facebook.com:facebook discord.com:discord discord.gg:discord stackoverflow.com:stackoverflow docs.rs:rust crates.io:rust npmjs.com:npm pypi.org:python archlinux.org:arch wiki.archlinux.org:arch";
    pub_fns!(
        is_valid_domain(d: &str) -> bool => !d.is_empty() && d.split('.').all(|l| !l.is_empty() && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        icon_for_domain(domain: &str) -> &'static str => MAP.split(' ').filter_map(|p| p.split_once(':')).find(|(d, _)| *d == domain).map_or("globe", |(_, i)| i);
        detect_single_url(text: &str) -> Option<LinkInfo> => {
            let t = text.trim();
            if t.is_empty() || t.len() > 8192 || t.chars().any(char::is_whitespace) { return None; }
            let lo = t.get(..8).unwrap_or(t).to_ascii_lowercase();
            if !(lo.starts_with("http://") || lo.starts_with("https://")) { return None; }
            let url = Url::parse(t).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
            let host = url.host_str()?.to_ascii_lowercase();
            let domain = host.strip_prefix("www.").unwrap_or(&host).to_string();
            is_valid_domain(&domain).then(|| { let icon = icon_for_domain(&domain).into(); LinkInfo { url: url.to_string(), domain, icon } })
        };
    );
}

pub mod format {
    use chrono::{DateTime, Local, Utc};
    #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
    pub enum RelativeAge {
        Now,
        Minutes(i64),
        Hours(i64),
        Days(i64),
    }
    fn sz(bytes: i64, prec: usize) -> String {
        let b = bytes.max(0);
        if b >= 1_048_576 {
            format!("{:.1} MB", b as f64 / 1_048_576.0)
        } else if b >= 1024 {
            format!("{:.*} KB", prec, b as f64 / 1024.0)
        } else {
            format!("{b} B")
        }
    }
    pub_fns!(
        human_bytes(b: i64) -> String => sz(b, 1);
        human_size(b: i64) -> String => sz(b, 0);
        format_full_time(ts: i64) -> String => DateTime::from_timestamp(ts, 0).map_or_else(|| "unknown".into(), |dt| dt.with_timezone(&Local).format("%a %b %-d %H:%M:%S %Y").to_string());
        relative_age_at(ts: i64, now: i64) -> RelativeAge => match now.saturating_sub(ts).max(0) { 0..=59 => RelativeAge::Now, s @ 60..=3_599 => RelativeAge::Minutes(s / 60), s @ 3_600..=86_399 => RelativeAge::Hours(s / 3_600), s => RelativeAge::Days(s / 86_400) };
        relative_age(ts: i64) -> RelativeAge => relative_age_at(ts, Utc::now().timestamp());
        relative_time_at(ts: i64, now: i64) -> String => match relative_age_at(ts, now) { RelativeAge::Now => "now".into(), RelativeAge::Minutes(m) => format!("{m} min"), RelativeAge::Hours(h) => format!("{h} hr"), RelativeAge::Days(d) => format!("{d} day") };
        relative_time(ts: i64) -> String => relative_time_at(ts, Utc::now().timestamp());
        masked_secret(v: &str) -> String => format!("********{}", v.chars().skip(v.chars().count().saturating_sub(4)).collect::<String>());
    );
}

pub mod ocr {
    use anyhow::{Context, Result, bail};
    use std::{
        io::Read,
        os::unix::process::CommandExt,
        process::{Child, Command, Stdio},
        thread,
        time::{Duration, Instant},
    };
    pub fn run_tesseract_with_options(
        img: &str,
        lang: &str,
        cmd: &str,
        secs: u64,
    ) -> Result<String> {
        let mut c = Command::new(cmd);
        c.args([img, "stdout", "-l", lang])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let mut ch = c.spawn().with_context(|| format!("spawning {cmd}"))?;
        let drain = |mut pipe: Box<dyn Read + Send>| {
            thread::spawn(move || {
                let mut b = Vec::new();
                let _ = pipe.read_to_end(&mut b);
                b
            })
        };
        let (out_t, err_t) = (
            drain(Box::new(ch.stdout.take().context("taking stdout")?)),
            drain(Box::new(ch.stderr.take().context("taking stderr")?)),
        );
        let dl = (secs > 0).then(|| Instant::now() + Duration::from_secs(secs));
        let st = match dl {
            None => ch.wait().with_context(|| format!("waiting for {cmd}"))?,
            Some(dl) => loop {
                if let Some(s) = ch
                    .try_wait()
                    .with_context(|| format!("waiting for {cmd}"))?
                {
                    break s;
                }
                if Instant::now() >= dl {
                    stop_group(&mut ch);
                    // A grandchild can keep the pipes open after the direct child
                    // dies. Don't wait for those readers past a short bound.
                    let _ = (
                        finish_drain(out_t, Duration::from_millis(200)),
                        finish_drain(err_t, Duration::from_millis(200)),
                    );
                    bail!("{cmd} timed out after {secs}s");
                }
                thread::sleep(Duration::from_millis(10));
            },
        };
        let (out, err) = (
            out_t.join().unwrap_or_default(),
            err_t.join().unwrap_or_default(),
        );
        anyhow::ensure!(
            st.success(),
            "{cmd} failed: {}",
            String::from_utf8_lossy(&err).trim()
        );
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    fn stop_group(ch: &mut Child) {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let pid = ch.id() as i32;
        // The child is its own process-group leader. Signal the group so a
        // wrapper's descendants cannot keep the output pipes open.
        unsafe {
            kill(-pid, 9);
            kill(pid, 9);
        }
        let deadline = Instant::now() + Duration::from_millis(200);
        loop {
            match ch.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                _ => {
                    let _ = ch.try_wait();
                    return;
                }
            }
        }
    }

    fn finish_drain(handle: thread::JoinHandle<Vec<u8>>, bound: Duration) -> Vec<u8> {
        let start = Instant::now();
        while !handle.is_finished() && start.elapsed() < bound {
            thread::sleep(Duration::from_millis(10));
        }
        if handle.is_finished() {
            handle.join().unwrap_or_default()
        } else {
            drop(handle);
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn leaf_modules_smoke() {
        let mut text = ClipboardEntry::test_text(1, "Title");
        text.text_content = Some("secret".into());
        assert_eq!(
            secrets::secret_value_from_entry(&text).as_deref(),
            Some("secret")
        );
        text.text_content = None;
        text.preview_text = Some("   ".into());
        assert!(secrets::summary_may_hold_secret(&text));
        assert_eq!(
            secrets::secret_value_from_entry(&ClipboardEntry::test_link(
                1,
                "https://example.com",
                "example.com"
            ))
            .as_deref(),
            Some("https://example.com")
        );
        let mut img = ClipboardEntry::test_image(1, "/tmp/t.png");
        assert!(
            secrets::secret_value_from_entry(&img).is_none()
                && !secrets::summary_may_hold_secret(&img)
        );
        img.data = EntryData::Image {
            file_path: String::new(),
            thumb_path: None,
            ocr_text: Some("ocr".into()),
        };
        assert_eq!(
            (
                secrets::secret_value_from_entry(&img).as_deref(),
                secrets::default_secret_alias(&img).as_str()
            ),
            (Some("ocr"), "OCR text")
        );
        assert!(!secrets::summary_may_hold_secret(
            &ClipboardEntry::test_color(1, "#ff0000", "hex")
        ));
        assert_eq!(
            (
                secrets::normalize_secret_alias("  Named  "),
                secrets::normalize_secret_alias("  ")
            ),
            ("Named", "Untitled secret")
        );
        let link = links::detect_single_url("https://github.com/owner/repo").unwrap();
        assert_eq!(
            (link.domain.as_str(), link.icon.as_str()),
            ("github.com", "github")
        );
        assert_eq!(
            links::detect_single_url("https://www.www.example.com/a")
                .unwrap()
                .domain,
            "www.example.com"
        );
        assert!(
            links::detect_single_url("example.com").is_none()
                && links::detect_single_url("ftp://example.com").is_none()
        );
        assert!(links::detect_single_url("https://fbsa_1f3a.fbs-admin-token-2026").is_none());
        assert_eq!(
            (
                format::human_bytes(12),
                format::human_bytes(2048),
                format::human_bytes(1_572_864)
            ),
            ("12 B".into(), "2.0 KB".into(), "1.5 MB".into())
        );
        assert_eq!(
            (
                format::human_size(12),
                format::human_size(2048),
                format::human_size(1_572_864)
            ),
            ("12 B".into(), "2 KB".into(), "1.5 MB".into())
        );
        assert_eq!(
            (
                format::masked_secret(""),
                format::masked_secret("abc"),
                format::masked_secret("secret-token")
            ),
            (
                "********".into(),
                "********abc".into(),
                "********oken".into()
            )
        );
        let now = chrono::Utc::now().timestamp();
        assert_eq!(
            (
                format::relative_age_at(now - 30, now),
                format::relative_age_at(now - 150, now),
                format::relative_time_at(now - 150, now),
                format::relative_age_at(now - 2 * 86_400, now)
            ),
            (
                format::RelativeAge::Now,
                format::RelativeAge::Minutes(2),
                "2 min".into(),
                format::RelativeAge::Days(2)
            )
        );
        let _ = (
            format::relative_age(i64::MIN),
            format::relative_age(i64::MAX),
        );
        let u = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let r = std::env::temp_dir().join(format!("rsclip-fav-{}-{u}", std::process::id()));
        let paths = RsclipPaths {
            config_dir: r.join("c"),
            state_dir: r.join("s"),
            data_dir: r.join("d"),
            db_path: r.join("s/db"),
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
        assert_eq!(
            favicons::domain_cache_key("github.com"),
            favicons::domain_cache_key("github.com")
        );
        favicons::enqueue_domain(&paths, "github.com").unwrap();
        assert!(
            std::fs::read_to_string(favicons::queue_path(&paths, "github.com"))
                .unwrap()
                .contains("\"github.com\"")
        );
        paths.ensure().unwrap();
        std::fs::write(favicons::icon_path(&paths, "github.com"), b"png").unwrap();
        assert!(!favicons::should_enqueue(&paths, "github.com"));
        favicons::clear_cache(&paths).unwrap();
        assert!(favicons::should_enqueue(&paths, "github.com"));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn ocr_timeout_does_not_wait_on_grandchild_pipes() {
        let dir = std::env::temp_dir().join(format!(
            "rsclip-ocr-timeout-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("wrap.sh");
        std::fs::write(&script, "#!/bin/sh\nsleep 20 &\nwait\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let started = std::time::Instant::now();
        let err = ocr::run_tesseract_with_options(
            script.to_str().unwrap(),
            "eng",
            script.to_str().unwrap(),
            1,
        )
        .unwrap_err();
        let elapsed = started.elapsed();
        assert!(err.to_string().contains("timed out"), "{err:#}");
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "timeout returned in {elapsed:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ocr_success_keeps_full_stdout() {
        let dir = std::env::temp_dir().join(format!(
            "rsclip-ocr-ok-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("ok.sh");
        std::fs::write(&script, "#!/bin/sh\necho 'hello ocr'\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out =
            ocr::run_tesseract_with_options("img", "eng", script.to_str().unwrap(), 5).unwrap();
        assert_eq!(out, "hello ocr");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
