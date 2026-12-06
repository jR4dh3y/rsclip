use anyhow::Result;

use crate::colors::{parse_color, rgb_text};
use crate::files::{normalize_file_references, parse_uri_list, preview_for_files, title_for_files};
use crate::format::human_bytes;
use crate::links::detect_single_url;
use crate::models::{NewEntry, NewEntryData as D};

pub fn classify_payload(mime: &str, hash: String, payload: &[u8]) -> Result<NewEntry> {
    let size = i64::try_from(payload.len()).unwrap_or(i64::MAX);
    if matches!(mime, "text/uri-list" | "x-special/gnome-copied-files") {
        let text = String::from_utf8_lossy(payload).into_owned();
        let src = (mime == "x-special/gnome-copied-files")
            .then(|| {
                let (h, r) = text.split_once('\n')?;
                matches!(h.trim_end_matches('\r'), "copy" | "cut").then_some(r)
            })
            .flatten()
            .unwrap_or(&text);
        let files = parse_uri_list(src);
        if !files.is_empty() {
            let norm = normalize_file_references(&files);
            let mut e = NewEntry::new(hash, "text/uri-list".into(), title_for_files(&files));
            e.preview_text = Some(preview_for_files(&files));
            e.size_bytes = i64::try_from(norm.len()).unwrap_or(size);
            e.text_content = Some(norm);
            e.data = D::File { source_app: None };
            return Ok(e);
        }
        return Ok(classify_text(mime, hash, text, size));
    }
    if mime.starts_with("text/") {
        let text = String::from_utf8_lossy(payload).into_owned();
        return Ok(classify_text(mime, hash, text, size));
    }
    let img = mime.starts_with("image/");
    let title = format!(
        "{} ({})",
        if img { "Image" } else { mime },
        human_bytes(size)
    );
    let mut e = NewEntry::new(hash, mime.into(), title);
    e.size_bytes = size;
    e.data = if img {
        D::Image {
            file_path: None,
            thumb_path: None,
            ocr_text: None,
        }
    } else if mime == "application/octet-stream" {
        D::File { source_app: None }
    } else {
        D::Unknown
    };
    Ok(e)
}

pub fn classify_text(mime: &str, hash: String, text: String, size_bytes: i64) -> NewEntry {
    let tr = text.trim_start();
    let short = (tr.len() <= 8192).then(|| tr.trim_end());
    let (title, pv, data) = if let Some(c) = short.and_then(parse_color) {
        let pv = format!("{}  {}", c.normalized_hex, rgb_text(c.rgb));
        (
            c.normalized_hex.clone(),
            pv,
            D::Color {
                value: c.normalized_hex,
                format: c.original_format,
            },
        )
    } else if let Some(l) = short.and_then(detect_single_url) {
        (
            l.domain.clone(),
            l.url.clone(),
            D::Link {
                url: l.url,
                domain: l.domain,
                icon: l.icon,
            },
        )
    } else {
        (first_line_title(tr), preview_text(tr), D::Text)
    };
    let mut e = NewEntry::new(hash, mime.into(), title);
    (e.preview_text, e.text_content, e.size_bytes, e.data) =
        (Some(pv), Some(text), size_bytes, data);
    e
}

fn first_line_title(text: &str) -> String {
    let head = &text[..text.floor_char_boundary(text.len().min(512))];
    let cut = head.len() < text.len();
    let line = match head.find('\n') {
        Some(p) => head[..p].trim(),
        None if cut => head.trim_start(),
        None => head.trim(),
    };
    if line.is_empty() {
        "Untitled text".into()
    } else if (cut && !head.contains('\n')) || line.chars().nth(96).is_some() {
        format!("{}...", line.chars().take(93).collect::<String>())
    } else {
        line.into()
    }
}

fn preview_text(text: &str) -> String {
    let (mut out, mut n, mut cut) = (String::with_capacity(320), 0usize, 0usize);
    let mut push = |ch: char| {
        n += 1;
        if n > 320 {
            out.truncate(cut);
            out.push_str("...");
            return false;
        }
        out.push(ch);
        if n == 317 {
            cut = out.len();
        }
        true
    };
    for (i, w) in text.split_whitespace().enumerate() {
        if (i > 0 && !push(' ')) || !w.chars().all(&mut push) {
            return out;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_links_colors_files_and_bounded_previews() {
        let link = classify_payload("text/plain", "h".into(), b"https://youtu.be/abc").unwrap();
        assert!(matches!(link.data, D::Link { ref icon, .. } if icon == "youtube"));
        assert!(matches!(
            classify_payload("text/plain", "h".into(), b"fastblobstorage.vercel.app")
                .unwrap()
                .data,
            D::Text
        ));
        assert!(matches!(
            classify_payload(
                "text/plain",
                "h".into(),
                b"https://fbsa_1f3a8e0389a8c0cbc656fca80307e478.fbs-admin-token-2026"
            )
            .unwrap()
            .data,
            D::Text
        ));
        assert!(
            matches!(classify_payload("text/plain", "h".into(), b"#c59edc").unwrap().data, D::Color { ref value, .. } if value == "#c59edc")
        );
        let f = classify_payload("text/uri-list", "h".into(), b"file:///tmp/a.txt\n").unwrap();
        assert_eq!(
            (
                f.title.as_str(),
                f.preview_text.as_deref(),
                f.text_content.as_deref()
            ),
            ("a.txt", Some("/tmp/a.txt"), Some("file:///tmp/a.txt\r\n"))
        );
        for action in ["copy", "cut"] {
            let g = classify_payload(
                "x-special/gnome-copied-files",
                "h".into(),
                format!("{action}\nfile:///tmp/a.txt\n").as_bytes(),
            )
            .unwrap();
            assert_eq!(g.text_content.as_deref(), Some("file:///tmp/a.txt\r\n"));
        }
        let big: String = (0..10_000).map(|i| format!("line {i}\n")).collect();
        let p = preview_text(&big);
        assert!(p.chars().count() == 320 && p.ends_with("..."));
        assert_eq!(
            preview_text(&format!("{}🙂 trailing", "a".repeat(316))),
            format!("{}🙂...", "a".repeat(316))
        );
        assert_eq!(preview_text("\u{2003}one\n\t two\u{00a0}"), "one two");
    }
}
