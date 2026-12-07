use std::{fs, io::Cursor, path::Path, time::Duration};

use anyhow::{Context, Result, anyhow, bail, ensure};
use image::ImageFormat;
use rsclip_core::{RsclipPaths, favicons as cf, storage::write_atomic};
use scraper::{Html, Selector};
use url::Url;

const TIMEOUT: Duration = Duration::from_millis(1200);
const HTML_CAP: usize = 64 * 1024;
const IMG_CAP: usize = 256 * 1024;

macro_rules! fns {
    ($( $vis:vis $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( $vis fn $f($($a: $t),*) -> $r { $b } )*
    };
}

fns!(
    pub fetch_and_cache_domain(paths: &RsclipPaths, domain: &str) -> Result<()> => {
        if !is_fetchable_domain(domain) { write_atomic(&cf::miss_path(paths, domain), b"miss\n")?; bail!("skipping non-public favicon domain: {domain}"); }
        fetch_from_origin(paths, domain, &Url::parse(&format!("https://{domain}"))?)
    };
    fetch_from_origin(paths: &RsclipPaths, domain: &str, origin: &Url) -> Result<()> => {
        let miss = cf::miss_path(paths, domain);
        match fetch_png(origin) {
            Ok(png) => { write_atomic(&cf::icon_path(paths, domain), &png)?; let _ = fs::remove_file(&miss); Ok(()) }
            Err(err) => { write_atomic(&miss, b"miss\n")?; Err(err) }
        }
    };
    allowed(origin: &Url, t: &Url) -> bool => matches!(t.scheme(), "http" | "https") && t.host_str().is_some_and(|h| Some(h) == origin.host_str() || is_fetchable_domain(h));
    is_svg(v: &str) -> bool => { let p = v.split(['?', '#']).next().unwrap_or(v); p.get(p.len().saturating_sub(4)..).is_some_and(|s| s.eq_ignore_ascii_case(".svg")) };
    is_fetchable_domain(d: &str) -> bool => {
        let Some((head, tld)) = d.rsplit_once('.') else { return false };
        !head.is_empty() && tld.len() >= 2 && tld.bytes().all(|b| b.is_ascii_alphabetic())
            && !matches!(tld, "home" | "internal" | "invalid" | "lan" | "local" | "test") && rsclip_core::links::is_valid_domain(d)
    };
    pub(crate) read_queue_domain(path: &Path) -> Result<String> => {
        let v: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
        v.get("domain").and_then(|v| v.as_str()).filter(|d| !d.trim().is_empty()).map(str::to_string).ok_or_else(|| anyhow!("queue file {} has no domain", path.display()))
    };
);

fn fetch_png(origin: &Url) -> Result<Vec<u8>> {
    ensure!(
        matches!(origin.scheme(), "http" | "https"),
        "unsupported scheme"
    );
    let cfg = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .timeout_per_call(Some(TIMEOUT))
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent("rsclipd/0.1 favicon-cache")
        .build();
    let agent = ureq::Agent::new_with_config(cfg);
    let try_img = |u: &Url| -> Option<Vec<u8>> {
        let b = fetch_bytes(&agent, origin, u, IMG_CAP).ok()?;
        let mut png = Cursor::new(Vec::new());
        image::load_from_memory(&b)
            .ok()?
            .thumbnail(64, 64)
            .write_to(&mut png, ImageFormat::Png)
            .ok()?;
        Some(png.into_inner())
    };
    if let Some(png) = try_img(&origin.join("/favicon.ico")?) {
        return Ok(png);
    }
    let html = fetch_bytes(&agent, origin, origin, HTML_CAP).context("fetching homepage HTML")?;
    let mut cands = discover_icon_candidates(origin, &String::from_utf8_lossy(&html));
    cands.sort_by_key(|(_, p)| *p);
    cands
        .into_iter()
        .take(4)
        .find_map(|(u, _)| try_img(&u))
        .context("all favicon candidates failed")
}

fn fetch_bytes(agent: &ureq::Agent, origin: &Url, initial: &Url, cap: usize) -> Result<Vec<u8>> {
    let mut cur = initial.clone();
    for _ in 0..=3 {
        ensure!(allowed(origin, &cur), "refusing non-public target: {cur}");
        let mut resp = agent
            .get(cur.as_str())
            .call()
            .with_context(|| format!("fetching {cur}"))?;
        let st = resp.status().as_u16();
        if matches!(st, 301 | 302 | 303 | 307 | 308) {
            let loc = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .context("redirect missing location")?;
            cur = cur.join(loc)?;
            continue;
        }
        ensure!((200..300).contains(&st), "HTTP {st} fetching {cur}");
        let bytes = resp
            .body_mut()
            .with_config()
            .limit((cap + 1) as u64)
            .read_to_vec()?;
        ensure!(bytes.len() <= cap, "response exceeded {cap} bytes");
        return Ok(bytes);
    }
    bail!("too many redirects fetching {initial}")
}

fn discover_icon_candidates(origin: &Url, html: &str) -> Vec<(Url, u8)> {
    let (doc, sel, mut out) = (
        Html::parse_document(html),
        Selector::parse("link").unwrap(),
        Vec::new(),
    );
    for el in doc.select(&sel) {
        let Some(rel) = el.value().attr("rel").map(str::to_ascii_lowercase) else {
            continue;
        };
        let Some(href) = el
            .value()
            .attr("href")
            .filter(|h| rel.contains("icon") && !is_svg(h))
        else {
            continue;
        };
        let Some(url) = origin
            .join(href)
            .ok()
            .filter(|u| allowed(origin, u) && !is_svg(u.path()))
        else {
            continue;
        };
        let t: Vec<_> = rel.split_ascii_whitespace().collect();
        let prio = if t == ["icon"] {
            0
        } else if t.contains(&"shortcut") && t.contains(&"icon") {
            1
        } else if t.contains(&"apple-touch-icon") {
            2
        } else {
            3
        };
        out.push((url, prio));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_paths(name: &str) -> RsclipPaths {
        let u = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let r = std::env::temp_dir().join(format!("rsclip-fav-{name}-{}-{u}", std::process::id()));
        RsclipPaths {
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
        }
    }
    fn png_bytes() -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        ImageBuffer::from_pixel(96, 96, Rgba([40u8, 120, 200, 255]))
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }
    fn start_server(
        routes: Vec<(&'static str, u16, Vec<u8>)>,
        max: usize,
    ) -> (Url, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: HashMap<String, (u16, Vec<u8>)> = routes
            .into_iter()
            .map(|(p, s, b)| (p.into(), (s, b)))
            .collect();
        let reqs = Arc::new(Mutex::new(Vec::new()));
        let rc = Arc::clone(&reqs);
        thread::spawn(move || {
            for stream in listener.incoming().take(max) {
                let Ok(mut s) = stream else { break };
                let mut buf = [0u8; 2048];
                let Ok(n) = s.read(&mut buf) else { continue };
                let path = String::from_utf8_lossy(&buf[..n])
                    .lines()
                    .next()
                    .and_then(|l| l.split_ascii_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                rc.lock().unwrap().push(path.clone());
                let (st, body) = routes.get(&path).cloned().unwrap_or((404, b"no".to_vec()));
                let _ = s.write_all(
                    format!(
                        "HTTP/1.1 {st} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .as_bytes(),
                );
                let _ = s.write_all(&body);
            }
        });
        (Url::parse(&format!("http://{addr}/")).unwrap(), reqs)
    }

    #[test]
    fn favicon_fetch_discovery_ssrf_and_error_cases() {
        let p = test_paths("ico");
        p.ensure().unwrap();
        let (o, _) = start_server(vec![("/favicon.ico", 200, png_bytes())], 1);
        fetch_from_origin(&p, "example.test", &o).unwrap();
        assert!(cf::icon_path(&p, "example.test").exists());
        let p2 = test_paths("html");
        p2.ensure().unwrap();
        let html = br#"<html><head><link rel="icon" href="/icon.png"></head></html>"#.to_vec();
        let (o2, reqs) = start_server(
            vec![
                ("/", 200, html),
                ("/favicon.ico", 404, b"no".to_vec()),
                ("/icon.png", 200, png_bytes()),
            ],
            3,
        );
        fetch_from_origin(&p2, "example.test", &o2).unwrap();
        assert_eq!(
            reqs.lock().unwrap().as_slice(),
            ["/favicon.ico", "/", "/icon.png"]
        );
        let p3 = test_paths("bad");
        p3.ensure().unwrap();
        let (o3, _) = start_server(vec![("/favicon.ico", 200, vec![0u8; IMG_CAP + 2])], 2);
        assert!(
            fetch_from_origin(&p3, "example.test", &o3).is_err()
                && cf::miss_path(&p3, "example.test").exists()
        );
        let pub_o = Url::parse("https://example.com/").unwrap();
        let found = discover_icon_candidates(
            &pub_o,
            r#"<link rel="icon" href="http://127.0.0.1:8080/a.png"><link rel="icon" href="http://localhost/b.png"><link rel="icon" href="/a.svg#v1"><link rel="icon" href="https://cdn.example.com/ok.png">"#,
        );
        assert_eq!(
            (found.len(), found[0].0.as_str()),
            (1, "https://cdn.example.com/ok.png")
        );
        assert!(!is_svg("/图标"));
        assert!(is_svg("/图标.svg"));
        assert!(is_svg("/icon.SVG?cache=1"));
        assert!(!is_svg("/icon.png"));
        let unicode = discover_icon_candidates(
            &pub_o,
            r#"<link rel="icon" href="/图标"><link rel="icon" href="/ok.png">"#,
        );
        assert!(unicode.iter().any(|u| u.0.path().ends_with("ok.png")));
        assert!(unicode.iter().any(|u| !u.0.path().ends_with("ok.png")));
    }
}
