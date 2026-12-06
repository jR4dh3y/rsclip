use std::process::{Command, Stdio};
use std::{fs, io::Write, thread, time::Duration};

use anyhow::{Context, Result, bail};

use crate::models::{ClipboardEntry, EntryData};

pub fn copy_entry(entry: &ClipboardEntry) -> Result<()> {
    copy_entry_with_writer(entry, write_clipboard)
}

fn copy_entry_with_writer(
    entry: &ClipboardEntry,
    mut write: impl FnMut(&str, &[u8]) -> Result<()>,
) -> Result<()> {
    match &entry.data {
        EntryData::Image { file_path: p, .. } => write(
            &entry.mime_type,
            &fs::read(p).with_context(|| format!("reading {p}"))?,
        ),
        EntryData::File { .. } => {
            let s = entry
                .text_content
                .as_deref()
                .context("file entry has no URI-list content")?;
            write("text/uri-list", s.as_bytes())
        }
        _ => {
            let s = entry
                .text_content
                .as_deref()
                .or(entry.preview_text.as_deref())
                .context("entry has no text content")?;
            write("text/plain", s.as_bytes())
        }
    }
}

pub fn paste_entry_with_method(
    e: &ClipboardEntry,
    auto: bool,
    delay: u64,
    method: &str,
) -> Result<()> {
    copy_entry(e)?;
    if auto {
        thread::sleep(Duration::from_millis(delay));
        let st = paste_command(method)?
            .status()
            .context("running paste tool")?;
        anyhow::ensure!(st.success(), "paste tool exited with {st}");
    }
    Ok(())
}

pub fn write_clipboard(mime_type: &str, bytes: &[u8]) -> Result<()> {
    let mut cmd = Command::new("wl-copy");
    cmd.args(["--type", mime_type]).stdin(Stdio::piped());
    let mut c = cmd.spawn().context("spawning wl-copy")?;
    c.stdin
        .as_mut()
        .context("opening wl-copy stdin")?
        .write_all(bytes)
        .context("writing clipboard payload")?;
    let st = c.wait().context("waiting for wl-copy")?;
    anyhow::ensure!(st.success(), "wl-copy exited with {st}");
    Ok(())
}

pub fn paste_command(method: &str) -> Result<Command> {
    match method.trim() {
        "wtype" => {
            let mut c = Command::new("wtype");
            c.args(["-M", "ctrl", "v", "-m", "ctrl"]);
            Ok(c)
        }
        "" => bail!("paste method is empty"),
        other => bail!("unsupported paste method '{other}'; supported method: wtype"),
    }
}

#[cfg(test)]
mod tests {
    use super::copy_entry_with_writer;
    use crate::models::ClipboardEntry;

    #[test]
    fn file_entry_writes_uri_list_or_errors_when_missing() {
        let mut writes = Vec::new();
        copy_entry_with_writer(
            &ClipboardEntry::test_file(1, "a.txt", Some("file:///tmp/a.txt\r\n")),
            |m, b| {
                writes.push((m.to_string(), b.to_vec()));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            writes,
            vec![("text/uri-list".into(), b"file:///tmp/a.txt\r\n".to_vec())]
        );
        assert!(
            copy_entry_with_writer(&ClipboardEntry::test_file(1, "a.txt", None), |_, _| Ok(()))
                .unwrap_err()
                .to_string()
                .contains("file entry has no URI-list content")
        );
    }
}
