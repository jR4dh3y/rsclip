use std::str::FromStr;

use anyhow::Result;
use chrono::Utc;
use rusqlite::{OptionalExtension, Params, Result as SqlRes, Row, ToSql, params};

use crate::models::{
    ClipboardEntry, EntryData as D, EntryFilter as F, EntryKind as K, NewEntry, NewEntryData as N,
    SecretEntry, SortMode as S,
};
use crate::secrets::normalize_secret_alias;
use crate::syntax::{CodeLanguage, detect_code_language};

use super::Database;

type Entries = Result<Vec<ClipboardEntry>>;
#[cfg(test)]
pub(super) const SUMMARY_TEXT_LIMIT_CHARS: usize = 8 * 1024;
const FTS_PAGE_CAP: usize = 256;
const FILTER_SQL: [&str; 8] = [
    "",
    " AND e.kind='text' AND e.code_lang IS NOT NULL",
    " AND e.kind='text' AND e.code_lang IS NULL",
    " AND e.kind='image' AND e.file_path IS NOT NULL",
    " AND e.kind='file'",
    " AND e.kind='link' AND e.link_url IS NOT NULL AND e.link_domain IS NOT NULL",
    " AND e.kind='color' AND e.color_value IS NOT NULL AND e.color_format IS NOT NULL",
    " AND e.pinned=1",
];
const ORDER_SQL: [&str; 5] = [
    " ORDER BY e.pinned DESC, e.updated_at DESC, e.id DESC",
    " ORDER BY e.updated_at DESC, e.id DESC",
    " ORDER BY e.updated_at ASC, e.id ASC",
    " ORDER BY e.kind ASC, e.updated_at DESC, e.id DESC",
    " ORDER BY e.use_count DESC, e.updated_at DESC, e.id DESC",
];
const FTS_TAGS: [&str; 8] = ["", "kcd", "ktx", "kim", "kfl", "kln", "kcl", "kpn"];
const SECRET_SQL: &str = "SELECT id,source_entry_id,alias,value,created_at,updated_at,last_used_at,use_count FROM secrets WHERE deleted=0 AND (?1='%%' OR alias LIKE ?1) ORDER BY updated_at DESC,id DESC LIMIT ?2 OFFSET ?3";
const COLS_FULL: &str = "e.id,e.content_hash,e.kind,e.mime_type,e.title,e.preview_text,e.text_content,e.file_path,e.thumb_path,e.source_app,e.link_url,e.link_domain,e.link_icon,e.color_value,e.color_format,e.pinned,e.copied_at,e.updated_at,e.last_used_at,e.use_count,e.size_bytes,CASE WHEN e.kind='image' THEN (SELECT o.text FROM ocr_results o WHERE o.entry_id=e.id) END,e.code_lang";
const COLS_SUM: &str = "e.id,CASE WHEN octet_length(e.content_hash)>8192 THEN substr(e.content_hash,1,8192) ELSE e.content_hash END,e.kind,CASE WHEN octet_length(e.mime_type)>8192 THEN substr(e.mime_type,1,8192) ELSE e.mime_type END,CASE WHEN octet_length(e.title)>8192 THEN substr(e.title,1,8192) ELSE e.title END,CASE WHEN octet_length(e.preview_text)>8192 THEN substr(e.preview_text,1,8192) ELSE e.preview_text END,CASE WHEN e.kind='text' THEN NULL ELSE CASE WHEN octet_length(e.text_content)>8192 THEN substr(e.text_content,1,8192) ELSE e.text_content END END,CASE WHEN octet_length(e.file_path)>8192 THEN substr(e.file_path,1,8192) ELSE e.file_path END,CASE WHEN octet_length(e.thumb_path)>8192 THEN substr(e.thumb_path,1,8192) ELSE e.thumb_path END,CASE WHEN octet_length(e.source_app)>8192 THEN substr(e.source_app,1,8192) ELSE e.source_app END,CASE WHEN octet_length(e.link_url)>8192 THEN substr(e.link_url,1,8192) ELSE e.link_url END,CASE WHEN octet_length(e.link_domain)>8192 THEN substr(e.link_domain,1,8192) ELSE e.link_domain END,CASE WHEN octet_length(e.link_icon)>8192 THEN substr(e.link_icon,1,8192) ELSE e.link_icon END,CASE WHEN octet_length(e.color_value)>8192 THEN substr(e.color_value,1,8192) ELSE e.color_value END,CASE WHEN octet_length(e.color_format)>8192 THEN substr(e.color_format,1,8192) ELSE e.color_format END,e.pinned,e.copied_at,e.updated_at,e.last_used_at,e.use_count,e.size_bytes,CASE WHEN e.kind='image' THEN (SELECT CASE WHEN octet_length(o.text)>8192 THEN substr(o.text,1,8192) ELSE o.text END FROM ocr_results o WHERE o.entry_id=e.id) END,e.code_lang";

fn now() -> i64 {
    Utc::now().timestamp()
}
fn cols(full: bool) -> &'static str {
    if full { COLS_FULL } else { COLS_SUM }
}
fn like_pat(q: &str) -> String {
    format!("%{}%", q.trim())
}

macro_rules! sql_ops {
    (exec $( $f:ident ( $($a:ident : $t:ty),* ) => $s:literal , [$($p:expr),*] );* $(;)?) => {
        $( pub fn $f(&self, $($a: $t),*) -> Result<()> { self.conn.execute($s, params![$($p),*])?; Ok(()) } )*
    };
    (exists $( $f:ident ( $($a:ident : $t:ty),* ) => $s:literal , [$($p:expr),*] );* $(;)?) => {
        $( pub fn $f(&self, $($a: $t),*) -> Result<bool> { Ok(self.count($s, params![$($p),*])? != 0) } )*
    };
    (fwd $s:ident; $( $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( pub fn $f(&$s, $($a: $t),*) -> $r { $b } )*
    };
}

impl Database {
    fn rows<T>(&self, s: &str, p: impl Params, f: fn(&Row<'_>) -> SqlRes<T>) -> Result<Vec<T>> {
        let mut st = self.conn.prepare_cached(s)?;
        Ok(st.query_map(p, f)?.collect::<SqlRes<_>>()?)
    }
    fn opt<T>(&self, s: &str, p: impl Params, f: fn(&Row<'_>) -> SqlRes<T>) -> Result<Option<T>> {
        Ok(self.conn.prepare_cached(s)?.query_row(p, f).optional()?)
    }
    fn count(&self, s: &str, p: impl Params) -> Result<usize> {
        Ok(self
            .conn
            .prepare_cached(s)?
            .query_row(p, |r| r.get::<_, i64>(0))?
            .max(0) as usize)
    }

    pub fn upsert_entry(&self, e: &NewEntry) -> Result<i64> {
        let x: [Option<&str>; 8] = match &e.data {
            N::Image {
                file_path: f,
                thumb_path: t,
                ..
            } => [
                f.as_deref(),
                t.as_deref(),
                None,
                None,
                None,
                None,
                None,
                None,
            ],
            N::File { source_app: a } => [None, None, a.as_deref(), None, None, None, None, None],
            N::Link {
                url: u,
                domain: d,
                icon: i,
            } => [None, None, None, Some(u), Some(d), Some(i), None, None],
            N::Color {
                value: v,
                format: f,
            } => [None, None, None, None, None, None, Some(v), Some(f)],
            N::Text | N::Unknown => [None; 8],
        };
        let body = e
            .preview_text
            .as_deref()
            .or(e.text_content.as_deref())
            .unwrap_or(&e.title);
        let lang = matches!(e.data, N::Text)
            .then(|| detect_code_language(body).map(|l| l.sourceview_id()))
            .flatten();
        let (ts, kind) = (now(), e.data.kind().as_str());
        let sql = "INSERT INTO entries (content_hash,kind,mime_type,title,code_lang,preview_text,text_content,file_path,thumb_path,source_app,link_url,link_domain,link_icon,color_value,color_format,copied_at,updated_at,size_bytes,deleted) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?16,?17,0) ON CONFLICT(content_hash) DO UPDATE SET kind=excluded.kind,mime_type=excluded.mime_type,title=excluded.title,code_lang=excluded.code_lang,preview_text=excluded.preview_text,text_content=excluded.text_content,file_path=COALESCE(excluded.file_path,entries.file_path),thumb_path=COALESCE(excluded.thumb_path,entries.thumb_path),source_app=excluded.source_app,link_url=excluded.link_url,link_domain=excluded.link_domain,link_icon=excluded.link_icon,color_value=excluded.color_value,color_format=excluded.color_format,updated_at=excluded.updated_at,size_bytes=excluded.size_bytes,deleted=0 RETURNING id";
        let mut p: Vec<&dyn ToSql> = vec![
            &e.content_hash,
            &kind,
            &e.mime_type,
            &e.title,
            &lang,
            &e.preview_text,
            &e.text_content,
        ];
        p.extend(x.iter().map(|v| v as &dyn ToSql));
        p.extend([&ts as &dyn ToSql, &e.size_bytes]);
        Ok(self
            .conn
            .prepare_cached(sql)?
            .query_row(p.as_slice(), |r| r.get(0))?)
    }

    sql_ops!(fwd self;
        list_entries(q: &str, f: F, s: S, n: usize) -> Entries => self.list_page(q, f, s, n, 0, true);
        list_entries_page(q: &str, f: F, s: S, n: usize, o: usize) -> Entries => self.list_page(q, f, s, n, o, true);
        list_entry_summaries_page(q: &str, f: F, s: S, n: usize, o: usize) -> Entries => self.list_page(q, f, s, n, o, false);
        list_link_domains() -> Result<Vec<String>> => self.rows("SELECT DISTINCT link_domain FROM entries WHERE deleted=0 AND kind='link' AND link_domain IS NOT NULL AND link_domain!='' ORDER BY link_domain ASC", [], |r| r.get(0));
        get_entry(id: i64) -> Result<Option<ClipboardEntry>> => self.opt(&format!("SELECT {COLS_FULL} FROM entries e WHERE e.id=?1 AND e.deleted=0"), params![id], entry_from_row);
        list_secrets(q: &str, lim: usize) -> Result<Vec<SecretEntry>> => self.list_secrets_page(q, lim, 0);
        list_secrets_page(q: &str, lim: usize, off: usize) -> Result<Vec<SecretEntry>> => self.rows(SECRET_SQL, params![like_pat(q), lim as i64, off as i64], secret_from_row);
        count_secrets(q: &str) -> Result<usize> => self.count("SELECT COUNT(*) FROM secrets WHERE deleted=0 AND (?1='%%' OR alias LIKE ?1)", params![like_pat(q)]);
        save_secret(src: Option<i64>, alias: &str, val: &str) -> Result<i64> => Ok(self.conn.query_row("INSERT INTO secrets (source_entry_id,alias,value,created_at,updated_at,deleted) VALUES (?1,?2,?3,?4,?4,0) ON CONFLICT(source_entry_id) DO UPDATE SET alias=excluded.alias,value=excluded.value,updated_at=excluded.updated_at,deleted=0 RETURNING id", params![src, normalize_secret_alias(alias), val, now()], |r| r.get(0))?);
        delete_unpinned_older_than_days(days: u32) -> Result<usize> => if days == 0 { Ok(0) } else { let ts = now(); Ok(self.conn.execute("UPDATE entries SET deleted=1,updated_at=?2 WHERE deleted=0 AND pinned=0 AND updated_at<?1", params![ts - i64::from(days) * 86_400, ts])?) };
        get_text_preview(id: i64, lim: usize) -> Result<Option<String>> => { let l = lim as i64; if lim <= super::ENTRY_TEXT_PREFIX_CHARS && let Some(b) = self.opt("SELECT substr(body,1,?2) FROM entry_text WHERE entry_id=?1 AND deleted=0", params![id, l], |r| r.get(0))? { return Ok(Some(b)); } Ok(self.opt("SELECT substr(text_content,1,?2) FROM entries WHERE id=?1 AND deleted=0", params![id, l], |r| r.get::<_, Option<String>>(0))?.flatten()) };
        delete_secret(id: i64) -> Result<()> => self.transaction(|db| { if let Some(src) = db.opt("UPDATE secrets SET deleted=1,updated_at=?2 WHERE id=?1 AND deleted=0 RETURNING source_entry_id", params![id, now()], |r| r.get::<_, Option<i64>>(0))?.flatten() { db.conn.execute("UPDATE entries SET deleted=0 WHERE id=?1", params![src])?; } Ok(()) });
    );
    sql_ops!(exec
        set_pinned(id: i64, pinned: bool) => "UPDATE entries SET pinned=?2,updated_at=?3 WHERE id=?1", [id, pinned, now()];
        delete_entry(id: i64) => "UPDATE entries SET deleted=1,updated_at=?2 WHERE id=?1", [id, now()];
        touch_used(id: i64) => "UPDATE entries SET last_used_at=?2,use_count=use_count+1 WHERE id=?1", [id, now()];
        save_ocr_result(id: i64, lang: &str, text: &str) => "INSERT INTO ocr_results (entry_id,status,text,language,created_at,updated_at) VALUES (?1,'done',?2,?3,?4,?4) ON CONFLICT(entry_id) DO UPDATE SET status='done',text=excluded.text,language=excluded.language,updated_at=excluded.updated_at", [id, text, lang, now()];
        rename_secret(id: i64, alias: &str) => "UPDATE secrets SET alias=?2,updated_at=?3 WHERE id=?1", [id, normalize_secret_alias(alias), now()];
        touch_secret_used(id: i64) => "UPDATE secrets SET last_used_at=?2,use_count=use_count+1 WHERE id=?1", [id, now()];
    );
    sql_ops!(exists
        has_recent_file_uri_list(uri: &str, secs: i64) => "SELECT EXISTS(SELECT 1 FROM entries WHERE deleted=0 AND kind='file' AND mime_type='text/uri-list' AND text_content=?1 AND updated_at>=?2)", [uri, now() - secs.max(0)];
        has_active_secret_value(v: &str) => "SELECT EXISTS(SELECT 1 FROM secrets WHERE deleted=0 AND value=?1)", [v];
    );

    fn list_page(&self, q: &str, f: F, s: S, n: usize, off: usize, full: bool) -> Entries {
        let (t, l, o) = (q.trim(), n as i64, off as i64);
        if let Some(fts) = fts_match_expr(t, f) {
            let cs =
                "SELECT COUNT(*) FROM (SELECT 1 FROM entry_fts WHERE entry_fts MATCH ?1 LIMIT ?2)";
            let hits = self.count(cs, params![&fts, (FTS_PAGE_CAP + 1) as i64])?;
            if hits == 0 {
                return Ok(Vec::new());
            }
            if hits <= FTS_PAGE_CAP {
                let (asc, ord) = (t.is_ascii(), ORDER_SQL[s as usize]);
                let lim = if asc {
                    " LIMIT ?2 OFFSET ?3"
                } else {
                    " LIMIT ?3 OFFSET ?4"
                };
                let sql = format!("{}{ord}{lim}", fts_join(cols(full), f, !asc));
                return if asc {
                    self.rows(&sql, params![fts, l, o], entry_from_row)
                } else {
                    self.rows(&sql, params![fts, like_pat(t), l, o], entry_from_row)
                };
            }
        }
        let sql = entry_page_sql(f, s, !t.is_empty(), full);
        if t.is_empty() {
            self.rows(&sql, params![l, o], entry_from_row)
        } else {
            self.rows(&sql, params![like_pat(t), l, o], entry_from_row)
        }
    }

    pub fn count_entries(&self, q: &str, f: F) -> Result<usize> {
        let t = q.trim();
        if let Some(fts) = fts_match_expr(t, f) {
            return if t.is_ascii() {
                self.count(
                    "SELECT COUNT(*) FROM entry_fts WHERE entry_fts MATCH ?1",
                    params![fts],
                )
            } else {
                self.count(&fts_join("COUNT(*)", f, true), params![fts, like_pat(t)])
            };
        }
        let sql = entry_count_sql(f, !t.is_empty());
        if t.is_empty() {
            self.count(&sql, [])
        } else {
            self.count(&sql, params![like_pat(t)])
        }
    }
}

macro_rules! from_row {
    ($r:ident => $T:ident { $( $f:ident : $e:expr ),* $(,)? }) => { Ok($T { $( $f: $e, )* }) };
}

fn entry_from_row(r: &Row<'_>) -> SqlRes<ClipboardEntry> {
    let opt = |i| r.get::<_, Option<String>>(i);
    let data = match K::from_str(&r.get::<_, String>(2)?).unwrap_or(K::Unknown) {
        K::Text => D::Text,
        K::Image => opt(7)?.map_or(D::Unknown, |file_path| D::Image {
            file_path,
            thumb_path: opt(8).ok().flatten(),
            ocr_text: opt(21).ok().flatten(),
        }),
        K::Link => match (opt(10)?, opt(11)?) {
            (Some(url), Some(domain)) => D::Link {
                url,
                domain,
                icon: opt(12)?.unwrap_or_else(|| "globe".into()),
            },
            _ => D::Unknown,
        },
        K::Color => match (opt(13)?, opt(14)?) {
            (Some(value), Some(format)) => D::Color { value, format },
            _ => D::Unknown,
        },
        K::File => D::File {
            source_app: opt(9)?,
        },
        K::Unknown => D::Unknown,
    };
    let kind = data.kind();
    let code_lang = (kind == K::Text)
        .then(|| opt(22).ok().flatten())
        .flatten()
        .as_deref()
        .and_then(CodeLanguage::from_sourceview_id);
    from_row!(r => ClipboardEntry {
        id: r.get(0)?, content_hash: r.get(1)?, kind: kind, mime_type: r.get(3)?, title: r.get(4)?,
        preview_text: opt(5)?, text_content: opt(6)?, pinned: r.get::<_, i64>(15)? != 0,
        copied_at: r.get(16)?, updated_at: r.get(17)?, last_used_at: r.get(18)?,
        use_count: r.get(19)?, size_bytes: r.get(20)?, data: data, code_lang: code_lang
    })
}

fn secret_from_row(r: &Row<'_>) -> SqlRes<SecretEntry> {
    from_row!(r => SecretEntry {
        id: r.get(0)?, source_entry_id: r.get(1)?, alias: r.get(2)?, value: r.get(3)?,
        created_at: r.get(4)?, updated_at: r.get(5)?, last_used_at: r.get(6)?, use_count: r.get(7)?
    })
}

fn fts_match_expr(t: &str, f: F) -> Option<String> {
    if t.chars().count() < 3 || t.bytes().any(|b| b == b'%' || b == b'_') {
        return None;
    }
    let (esc, tag) = (t.replace('"', "\"\""), FTS_TAGS[f as usize]);
    let c = "{title preview body link_url link_domain color_value ocr_text}";
    Some(if tag.is_empty() {
        format!("{c} : \"{esc}\"")
    } else {
        format!("{c} : \"{esc}\" AND tags : \"{tag}\"")
    })
}
fn where_sql(prefix: &str, f: F, p: Option<&str>) -> String {
    let mut sql = format!("{prefix}{}", FILTER_SQL[f as usize]);
    if let Some(p) = p {
        append_search(&mut sql, p);
    }
    sql
}
fn fts_join(sel: &str, f: F, verify: bool) -> String {
    where_sql(
        &format!(
            "SELECT {sel} FROM entry_fts f JOIN entries e ON e.id=f.rowid WHERE f.entry_fts MATCH ?1 AND e.deleted=0"
        ),
        f,
        verify.then_some("?2"),
    )
}
pub(super) fn entry_page_sql(f: F, s: S, has_q: bool, full: bool) -> String {
    let lim = if has_q {
        " LIMIT ?2 OFFSET ?3"
    } else {
        " LIMIT ?1 OFFSET ?2"
    };
    format!(
        "{}{}{lim}",
        like_sql(cols(full), f, has_q),
        ORDER_SQL[s as usize]
    )
}
pub(super) fn entry_count_sql(f: F, has_q: bool) -> String {
    like_sql("COUNT(*)", f, has_q)
}
fn like_sql(sel: &str, f: F, has_q: bool) -> String {
    where_sql(
        &format!("SELECT {sel} FROM entries e WHERE e.deleted=0"),
        f,
        has_q.then_some("?1"),
    )
}
#[cfg(test)]
pub(super) fn append_entry_filter(sql: &mut String, f: F) {
    sql.push_str(FILTER_SQL[f as usize]);
}
#[cfg(test)]
pub(super) fn append_entry_search(sql: &mut String) {
    append_search(sql, "?1");
}
fn append_search(sql: &mut String, p: &str) {
    sql.push_str(&format!(" AND (e.title LIKE {p} OR e.preview_text LIKE {p} OR (e.kind='text' AND EXISTS (SELECT 1 FROM entry_text t WHERE t.entry_id=e.id AND t.deleted=0 AND t.body LIKE {p})) OR (e.kind='link' AND (e.link_url LIKE {p} OR e.link_domain LIKE {p})) OR (e.kind='color' AND e.color_value LIKE {p}) OR (e.kind='image' AND EXISTS (SELECT 1 FROM ocr_results o WHERE o.entry_id=e.id AND o.text LIKE {p})))"));
}
