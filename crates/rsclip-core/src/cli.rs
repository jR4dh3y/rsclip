use std::io::{self, Write};

use anyhow::{Context, Result};

use crate::models::{ClipboardEntry, EntryFilter, EntryKind, SortMode};

const VALUE_OPTIONS: &str = "--query --filter --sort --limit --mime --delay-ms --lang";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListEntriesArgs<'a> {
    pub query: &'a str,
    pub filter: EntryFilter,
    pub sort: SortMode,
    pub limit: usize,
    pub json: bool,
}

fn non_values(args: &[String]) -> Vec<&str> {
    let (mut out, mut i) = (Vec::new(), 0);
    while i < args.len() {
        if VALUE_OPTIONS.split(' ').any(|o| o == args[i]) {
            i += 2;
        } else {
            out.push(args[i].as_str());
            i += 1;
        }
    }
    out
}

pub fn parse_list_entries_args(args: &[String]) -> ListEntriesArgs<'_> {
    let opt = |k| option_value(args, k);
    ListEntriesArgs {
        query: opt("--query").unwrap_or(""),
        filter: EntryFilter::parse(opt("--filter").unwrap_or("all")),
        sort: SortMode::parse(opt("--sort").unwrap_or("default")),
        limit: opt("--limit").and_then(|v| v.parse().ok()).unwrap_or(100),
        json: flag(args, "--json"),
    }
}
pub fn option_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == name)
        .map(|w| w[1].as_str())
}
pub fn flag(args: &[String], name: &str) -> bool {
    non_values(args).contains(&name)
}
pub fn positional_i64(args: &[String], index: usize, label: &str) -> Result<i64> {
    let nv = non_values(args);
    let raw = nv.into_iter().filter(|a| !a.starts_with("--")).nth(index);
    raw.with_context(|| format!("missing {label}"))?
        .parse()
        .with_context(|| format!("invalid {label}"))
}
pub fn print_entries(entries: &[ClipboardEntry], json: bool) -> Result<()> {
    write_entries(&mut io::stdout().lock(), entries, json)
}
pub fn write_entries(w: &mut impl Write, entries: &[ClipboardEntry], json: bool) -> Result<()> {
    if json {
        return Ok(writeln!(w, "{}", serde_json::to_string_pretty(entries)?)?);
    }
    for e in entries {
        let body = e
            .preview_text
            .as_deref()
            .or(e.text_content.as_deref())
            .unwrap_or("");
        let lang = (e.kind == EntryKind::Text)
            .then(|| {
                e.code_lang
                    .or_else(|| crate::syntax::detect_code_language(body))
            })
            .flatten();
        let kind = lang.map_or(e.kind.as_str(), |l| l.display_name());
        writeln!(
            w,
            "#{:<4} {:<6} {:<1} {}",
            e.id,
            kind,
            if e.pinned { "P" } else { " " },
            e.title
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_args_and_writes_entries() {
        let mk = |v: &[&str]| v.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        let a = mk(&[
            "--query",
            "needle",
            "--filter",
            "images",
            "--sort",
            "most-used",
            "--limit",
            "25",
            "--json",
        ]);
        let p = parse_list_entries_args(&a);
        assert_eq!(
            (p.query, p.filter, p.sort, p.limit, p.json),
            ("needle", EntryFilter::Images, SortMode::MostUsed, 25, true)
        );
        assert_eq!(positional_i64(&mk(&["42", "--off"]), 0, "id").unwrap(), 42);
        assert_eq!(
            positional_i64(&mk(&["--delay-ms", "200", "7"]), 0, "id").unwrap(),
            7
        );
        assert!(!flag(&mk(&["--query", "--json"]), "--json"));
        assert!(
            positional_i64(&mk(&["abc"]), 0, "id").is_err()
                && positional_i64(&[], 0, "id").is_err()
        );
        let mut e = ClipboardEntry::test_text(7, "Title");
        e.pinned = true;
        let mut out = Vec::new();
        write_entries(&mut out, &[e.clone()], false).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "#7    text   P Title\n");
        e.preview_text = Some("fn main() {\n    println!(\"hi\");\n}".into());
        let mut out = Vec::new();
        write_entries(&mut out, &[e], false).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "#7    Rust   P Title\n");
    }
}
