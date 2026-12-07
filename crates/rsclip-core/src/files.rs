use std::path::{Path, PathBuf};

use url::Url;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileReference {
    pub uri: String,
    pub path: PathBuf,
}
pub struct BoundedUriList {
    pub files: Vec<FileReference>,
    pub truncated: bool,
}

pub const URI_LIST_PREVIEW_MAX_FILES: usize = 500;
pub const URI_LIST_PREVIEW_MAX_SCANNED_LINES: usize = 1000;

fn parse_uris(
    payload: &str,
    max_files: usize,
    max_bytes: usize,
    max_lines: usize,
) -> BoundedUriList {
    let bounded = if payload.len() <= max_bytes {
        payload
    } else {
        payload[..payload.floor_char_boundary(max_bytes)]
            .rfind('\n')
            .map_or("", |p| &payload[..p + 1])
    };
    let (mut truncated, mut files) = (bounded.len() < payload.len(), Vec::new());
    for (scanned, raw) in bounded.lines().enumerate() {
        if scanned >= max_lines {
            truncated = true;
            break;
        }
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(file) = parse_file_uri(line) {
            if files.len() >= max_files {
                truncated = true;
                break;
            }
            files.push(file);
        }
    }
    BoundedUriList { files, truncated }
}

pub fn parse_uri_list_bounded(payload: &str, max_files: usize, max_bytes: usize) -> BoundedUriList {
    parse_uris(
        payload,
        max_files,
        max_bytes,
        URI_LIST_PREVIEW_MAX_SCANNED_LINES,
    )
}
pub fn parse_uri_list(payload: &str) -> Vec<FileReference> {
    parse_uris(payload, usize::MAX, usize::MAX, usize::MAX).files
}

pub fn normalize_path_or_uri_list(payload: &str) -> Option<String> {
    let files: Vec<_> = payload
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            if l.starts_with("file://") {
                return parse_file_uri(l);
            }
            let p = Path::new(l);
            let uri = p
                .is_absolute()
                .then(|| Url::from_file_path(p).ok())
                .flatten()?
                .to_string();
            Some(FileReference {
                uri,
                path: p.to_path_buf(),
            })
        })
        .collect::<Option<_>>()?;
    (!files.is_empty()).then(|| normalize_file_references(&files))
}

pub(crate) fn normalize_file_references(files: &[FileReference]) -> String {
    let cap = files.iter().map(|f| f.uri.len() + 2).sum();
    files.iter().fold(String::with_capacity(cap), |mut s, f| {
        s.push_str(&f.uri);
        s.push_str("\r\n");
        s
    })
}

pub(crate) fn title_for_files(files: &[FileReference]) -> String {
    let name = |f: &FileReference| {
        f.path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty())
            .map_or_else(
                || {
                    let p = f.path.to_string_lossy();
                    if p.is_empty() {
                        f.uri.clone()
                    } else {
                        p.into_owned()
                    }
                },
                str::to_string,
            )
    };
    match files {
        [] => "Files".into(),
        [f] => name(f),
        [first, rest @ ..] => format!("{} + {} more", name(first), rest.len()),
    }
}

pub(crate) fn preview_for_files(files: &[FileReference]) -> String {
    files
        .iter()
        .map(|f| f.path.to_string_lossy())
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_file_uri(line: &str) -> Option<FileReference> {
    if let Some(r) = line.strip_prefix("file:///")
        && !r.starts_with('.')
        && !r.contains("/.")
        && r.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-_.~".contains(&b))
    {
        return Some(FileReference {
            uri: line.into(),
            path: PathBuf::from(&line[7..]),
        });
    }
    let path = Url::parse(line)
        .ok()
        .filter(|u| u.scheme() == "file")?
        .to_file_path()
        .ok()?;
    Some(FileReference {
        uri: Url::from_file_path(&path).ok()?.to_string(),
        path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_normalizes_and_bounds_uri_lists() {
        let files =
            parse_uri_list("file:///tmp/a.txt\n# c\nhttps://x.com\nfile:///tmp/a%20b%23c.txt\r\n");
        assert_eq!(
            (files.len(), &files[0].path, &files[1].path),
            (
                2,
                &PathBuf::from("/tmp/a.txt"),
                &PathBuf::from("/tmp/a b#c.txt")
            )
        );
        let f2 = parse_uri_list("# c\nfile:///tmp/a%20b.txt\nfile:///tmp/c.txt");
        assert_eq!(
            normalize_file_references(&f2),
            "file:///tmp/a%20b.txt\r\nfile:///tmp/c.txt\r\n"
        );
        assert_eq!(
            (
                title_for_files(&f2[..1]).as_str(),
                title_for_files(&f2).as_str()
            ),
            ("a b.txt", "a b.txt + 1 more")
        );
        assert_eq!(preview_for_files(&f2), "/tmp/a b.txt\n/tmp/c.txt");
        assert_eq!(
            normalize_path_or_uri_list("/tmp/a b.txt\nfile:///tmp/c.txt").unwrap(),
            "file:///tmp/a%20b.txt\r\nfile:///tmp/c.txt\r\n"
        );
        assert_eq!(normalize_path_or_uri_list("not a path"), None);
        let b = parse_uri_list_bounded("file:///tmp/a.txt\nfile:///tmp/b.txt\n", 500, 20);
        assert!(b.truncated && b.files.len() == 1);
        assert!(parse_uri_list_bounded(&"\n".repeat(2000), 500, 1024 * 1024).truncated);
        assert!(!parse_uri_list_bounded("", 500, 1024 * 1024).truncated);
    }
}
