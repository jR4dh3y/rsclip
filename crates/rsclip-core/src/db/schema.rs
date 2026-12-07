use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::syntax::detect_code_language;

use super::{Database, ENTRY_TEXT_PREFIX_CHARS};

const SCHEMA_USER_VERSION: i32 = 9;
const ENTRIES_COLS_DDL: &str = "id INTEGER PRIMARY KEY AUTOINCREMENT, content_hash TEXT NOT NULL, kind TEXT NOT NULL, mime_type TEXT NOT NULL, pinned INTEGER NOT NULL DEFAULT 0, copied_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0, last_used_at INTEGER, use_count INTEGER NOT NULL DEFAULT 0, size_bytes INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0, title TEXT NOT NULL, code_lang TEXT, link_domain TEXT, link_icon TEXT, color_value TEXT, color_format TEXT, source_app TEXT, file_path TEXT, thumb_path TEXT, link_url TEXT, preview_text TEXT, text_content TEXT";
const ENTRIES_COLS_LIST: &str = "id, content_hash, kind, mime_type, pinned, copied_at, updated_at, last_used_at, use_count, size_bytes, deleted, title, code_lang, link_domain, link_icon, color_value, color_format, source_app, file_path, thumb_path, link_url, preview_text, text_content";
const ENTRY_INDEXES_SQL: &str = "CREATE UNIQUE INDEX IF NOT EXISTS idx_entries_hash ON entries(content_hash);CREATE INDEX IF NOT EXISTS idx_entries_updated_at ON entries(deleted, updated_at DESC, id DESC);CREATE INDEX IF NOT EXISTS idx_entries_pinned_updated ON entries(deleted, pinned DESC, updated_at DESC, id DESC);CREATE INDEX IF NOT EXISTS idx_entries_kind_pinned_updated ON entries(deleted, kind, pinned DESC, updated_at DESC, id DESC);CREATE INDEX IF NOT EXISTS idx_entries_type_sort ON entries(deleted, kind ASC, updated_at DESC, id DESC);CREATE INDEX IF NOT EXISTS idx_entries_most_used ON entries(deleted, use_count DESC, updated_at DESC, id DESC);CREATE INDEX IF NOT EXISTS idx_entries_kind_used ON entries(deleted, kind, use_count DESC, updated_at DESC, id DESC);CREATE INDEX IF NOT EXISTS idx_entries_pinned_type ON entries(deleted, pinned, kind ASC, updated_at DESC, id DESC) WHERE deleted = 0 AND pinned = 1;CREATE INDEX IF NOT EXISTS idx_entries_pinned_used ON entries(deleted, pinned, use_count DESC, updated_at DESC, id DESC) WHERE deleted = 0 AND pinned = 1;CREATE INDEX IF NOT EXISTS idx_entries_code_pinned_updated ON entries(deleted, kind, pinned DESC, updated_at DESC, id DESC) WHERE deleted = 0 AND kind = 'text' AND code_lang IS NOT NULL;CREATE INDEX IF NOT EXISTS idx_entries_plain_pinned_updated ON entries(deleted, kind, pinned DESC, updated_at DESC, id DESC) WHERE deleted = 0 AND kind = 'text' AND code_lang IS NULL;CREATE INDEX IF NOT EXISTS idx_entries_code_used ON entries(deleted, kind, use_count DESC, updated_at DESC, id DESC) WHERE deleted = 0 AND kind = 'text' AND code_lang IS NOT NULL;CREATE INDEX IF NOT EXISTS idx_entries_plain_used ON entries(deleted, kind, use_count DESC, updated_at DESC, id DESC) WHERE deleted = 0 AND kind = 'text' AND code_lang IS NULL;CREATE INDEX IF NOT EXISTS idx_entries_valid_images ON entries(deleted, kind, pinned DESC, updated_at DESC, id DESC) WHERE deleted = 0 AND kind = 'image' AND file_path IS NOT NULL;CREATE INDEX IF NOT EXISTS idx_entries_valid_links ON entries(deleted, kind, pinned DESC, updated_at DESC, id DESC) WHERE deleted = 0 AND kind = 'link' AND link_url IS NOT NULL AND link_domain IS NOT NULL;CREATE INDEX IF NOT EXISTS idx_entries_valid_colors ON entries(deleted, kind, pinned DESC, updated_at DESC, id DESC) WHERE deleted = 0 AND kind = 'color' AND color_value IS NOT NULL AND color_format IS NOT NULL;CREATE INDEX IF NOT EXISTS idx_entries_domain ON entries(link_domain);";

fn fts_tags(p: &str) -> String {
    format!(
        "CASE WHEN {p}.kind='text' THEN CASE WHEN {p}.code_lang IS NOT NULL THEN 'kcd' ELSE 'ktx' END WHEN {p}.kind='image' AND {p}.file_path IS NOT NULL THEN 'kim' WHEN {p}.kind='file' THEN 'kfl' WHEN {p}.kind='link' AND {p}.link_url IS NOT NULL AND {p}.link_domain IS NOT NULL THEN 'kln' WHEN {p}.kind='color' AND {p}.color_value IS NOT NULL AND {p}.color_format IS NOT NULL THEN 'kcl' ELSE '' END || CASE WHEN {p}.pinned != 0 THEN ' kpn' ELSE '' END"
    )
}

fn fts_insert(w: &str, ocr: &str) -> String {
    let (p, tags) = (ENTRY_TEXT_PREFIX_CHARS, fts_tags("e"));
    format!(
        "INSERT INTO entry_fts(rowid,title,preview,body,link_url,link_domain,color_value,ocr_text,tags) SELECT e.id,e.title,COALESCE(e.preview_text,''),CASE WHEN e.kind='text' THEN substr(COALESCE(e.text_content,''),1,{p}) ELSE '' END,CASE WHEN e.kind='link' THEN COALESCE(e.link_url,'') ELSE '' END,CASE WHEN e.kind='link' THEN COALESCE(e.link_domain,'') ELSE '' END,CASE WHEN e.kind='color' THEN COALESCE(e.color_value,'') ELSE '' END,{ocr},({tags}) FROM entries e WHERE {w};"
    )
}

impl Database {
    fn col_names(&self, table: &str) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(&format!("PRAGMA table_info({table})"))?;
        Ok(st
            .query_map([], |r| r.get("name"))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn migrate(&self) -> Result<()> {
        let cur: i32 = self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))?;
        if cur >= SCHEMA_USER_VERSION {
            return Ok(());
        }
        // Foreign keys cannot change inside a transaction. Turn them off before
        // taking the write lock so a table rebuild can drop `entries`.
        self.conn.pragma_update(None, "foreign_keys", false)?;
        if let Err(err) = self.conn.execute_batch("BEGIN IMMEDIATE") {
            self.conn.pragma_update(None, "foreign_keys", true)?;
            return Err(err.into());
        }
        let res = (|| -> Result<bool> {
            let cur: i32 = self
                .conn
                .pragma_query_value(None, "user_version", |r| r.get(0))?;
            if cur >= SCHEMA_USER_VERSION {
                return Ok(false);
            }
            let rebuilt = self.migrate_locked(cur)?;
            self.conn
                .pragma_update(None, "user_version", SCHEMA_USER_VERSION)?;
            Ok(rebuilt)
        })();
        let fin = self
            .conn
            .execute_batch(if res.is_ok() { "COMMIT" } else { "ROLLBACK" });
        self.conn.pragma_update(None, "foreign_keys", true)?;
        let rebuilt = res?;
        fin?;
        if rebuilt {
            let _ = self.conn.execute_batch("VACUUM");
        }
        Ok(())
    }

    fn migrate_locked(&self, cur: i32) -> Result<bool> {
        if cur < 1 {
            self.conn.execute_batch(&format!("CREATE TABLE IF NOT EXISTS entries ({ENTRIES_COLS_DDL});CREATE TABLE IF NOT EXISTS ocr_results (entry_id INTEGER PRIMARY KEY, status TEXT NOT NULL, text TEXT, language TEXT, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, FOREIGN KEY(entry_id) REFERENCES entries(id));CREATE TABLE IF NOT EXISTS secrets (id INTEGER PRIMARY KEY AUTOINCREMENT, source_entry_id INTEGER UNIQUE, alias TEXT NOT NULL, value TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, last_used_at INTEGER, use_count INTEGER NOT NULL DEFAULT 0, deleted INTEGER NOT NULL DEFAULT 0, FOREIGN KEY(source_entry_id) REFERENCES entries(id));CREATE INDEX IF NOT EXISTS idx_secrets_alias ON secrets(alias);CREATE INDEX IF NOT EXISTS idx_secrets_value ON secrets(value);"))?;
            self.ensure_columns("entries", "code_lang:TEXT|file_path:TEXT|thumb_path:TEXT|source_app:TEXT|link_url:TEXT|link_domain:TEXT|link_icon:TEXT|color_value:TEXT|color_format:TEXT|pinned:INTEGER NOT NULL DEFAULT 0|copied_at:INTEGER NOT NULL DEFAULT 0|updated_at:INTEGER NOT NULL DEFAULT 0|last_used_at:INTEGER|use_count:INTEGER NOT NULL DEFAULT 0|size_bytes:INTEGER NOT NULL DEFAULT 0|deleted:INTEGER NOT NULL DEFAULT 0")?;
            self.ensure_columns("secrets", "last_used_at:INTEGER|use_count:INTEGER NOT NULL DEFAULT 0|deleted:INTEGER NOT NULL DEFAULT 0")?;
            self.conn.execute_batch("UPDATE entries SET kind='text', title=substr(text_content,1,96), preview_text=substr(text_content,1,320), link_url=NULL, link_domain=NULL, link_icon=NULL WHERE kind='link' AND text_content IS NOT NULL AND trim(text_content)!='' AND lower(trim(text_content)) NOT LIKE 'http://%' AND lower(trim(text_content)) NOT LIKE 'https://%';")?;
        }
        self.conn.execute_batch("CREATE TABLE IF NOT EXISTS entry_text (entry_id INTEGER PRIMARY KEY, code_lang TEXT, body TEXT NOT NULL, deleted INTEGER NOT NULL DEFAULT 0); CREATE INDEX IF NOT EXISTS idx_secrets_value ON secrets(value);")?;
        self.ensure_columns("entries", "code_lang:TEXT")?;
        self.ensure_columns("entry_text", "deleted:INTEGER NOT NULL DEFAULT 0")?;
        let rebuilt = self.col_names("entries")?.last().map(String::as_str) != Some("text_content");
        if rebuilt {
            self.rebuild_entries_table()?;
        }
        let p = ENTRY_TEXT_PREFIX_CHARS;
        self.conn.execute_batch(&format!(
            "UPDATE entries SET code_lang=(SELECT t.code_lang FROM entry_text t WHERE t.entry_id=entries.id) WHERE kind='text' AND code_lang IS NULL AND EXISTS (SELECT 1 FROM entry_text t WHERE t.entry_id=entries.id AND t.code_lang IS NOT NULL);\
             INSERT OR IGNORE INTO entry_text (entry_id, code_lang, body, deleted) SELECT id, code_lang, substr(COALESCE(text_content, preview_text, ''), 1, {p}), deleted FROM entries WHERE kind = 'text';\
             UPDATE entry_text SET deleted=(SELECT e.deleted FROM entries e WHERE e.id=entry_text.entry_id), code_lang=COALESCE(code_lang,(SELECT e.code_lang FROM entries e WHERE e.id=entry_text.entry_id)) WHERE EXISTS (SELECT 1 FROM entries e WHERE e.id=entry_text.entry_id);\
             DELETE FROM entry_text WHERE NOT EXISTS (SELECT 1 FROM entries e WHERE e.id=entry_text.entry_id AND e.kind='text');\
             DROP INDEX IF EXISTS idx_entries_copied_at;DROP INDEX IF EXISTS idx_entries_pinned;DROP INDEX IF EXISTS idx_entries_kind;DROP INDEX IF EXISTS idx_entries_updated_at;DROP INDEX IF EXISTS idx_entries_pinned_updated;DROP INDEX IF EXISTS idx_entries_kind_pinned_updated;DROP INDEX IF EXISTS idx_entries_type_sort;DROP INDEX IF EXISTS idx_entries_most_used;DROP INDEX IF EXISTS idx_entries_kind_used;DROP INDEX IF EXISTS idx_entry_text_code;DROP INDEX IF EXISTS idx_entry_text_plain;DROP INDEX IF EXISTS idx_secrets_updated_at;\
             CREATE INDEX IF NOT EXISTS idx_secrets_updated_at ON secrets(deleted, updated_at DESC, id DESC);{ENTRY_INDEXES_SQL}"
        ))?;
        let mut st = self.conn.prepare("SELECT e.id, e.code_lang, COALESCE(NULLIF((SELECT t.body FROM entry_text t WHERE t.entry_id=e.id), ''), e.preview_text, e.title) FROM entries e WHERE e.kind='text'")?;
        let rows: Vec<(i64, Option<String>, Option<String>)> = st
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut ue = self
            .conn
            .prepare("UPDATE entries SET code_lang=?2 WHERE id=?1")?;
        let mut ut = self
            .conn
            .prepare("UPDATE entry_text SET code_lang=?2 WHERE entry_id=?1")?;
        for (id, prev, body) in rows {
            let next = body
                .as_deref()
                .and_then(detect_code_language)
                .map(|l| l.sourceview_id());
            if prev.as_deref() != next {
                ue.execute(params![id, next])?;
                ut.execute(params![id, next])?;
            }
        }
        let tags_new = fts_tags("NEW");
        let fts_all = fts_insert(
            "e.deleted = 0",
            "CASE WHEN e.kind='image' THEN COALESCE((SELECT o.text FROM ocr_results o WHERE o.entry_id=e.id),'') ELSE '' END",
        );
        let fts_ocr_n = fts_insert(
            "e.id = NEW.entry_id AND e.deleted = 0",
            "COALESCE(NEW.text,'')",
        );
        let fts_ocr_o = fts_insert("e.id = OLD.entry_id AND e.deleted = 0", "''");
        let fts_new = format!(
            "INSERT INTO entry_fts(rowid,title,preview,body,link_url,link_domain,color_value,ocr_text,tags) SELECT NEW.id,NEW.title,COALESCE(NEW.preview_text,''),CASE WHEN NEW.kind='text' THEN substr(COALESCE(NEW.text_content,''),1,{p}) ELSE '' END,CASE WHEN NEW.kind='link' THEN COALESCE(NEW.link_url,'') ELSE '' END,CASE WHEN NEW.kind='link' THEN COALESCE(NEW.link_domain,'') ELSE '' END,CASE WHEN NEW.kind='color' THEN COALESCE(NEW.color_value,'') ELSE '' END"
        );
        self.conn.execute_batch(&format!(
            "DROP TRIGGER IF EXISTS entry_text_after_insert;DROP TRIGGER IF EXISTS entry_text_after_update;DROP TRIGGER IF EXISTS entry_text_after_delete;DROP TRIGGER IF EXISTS entry_fts_after_insert;DROP TRIGGER IF EXISTS entry_fts_after_update;DROP TRIGGER IF EXISTS entry_fts_after_delete;DROP TRIGGER IF EXISTS entry_text_code_lang_fts;DROP TRIGGER IF EXISTS ocr_after_insert_fts;DROP TRIGGER IF EXISTS ocr_after_update_fts;DROP TRIGGER IF EXISTS ocr_after_delete_fts;\
             CREATE VIRTUAL TABLE IF NOT EXISTS entry_fts USING fts5(title,preview,body,link_url,link_domain,color_value,ocr_text,tags,tokenize='trigram');DELETE FROM entry_fts;{fts_all}\
             CREATE TRIGGER entry_text_after_insert AFTER INSERT ON entries WHEN NEW.kind='text' BEGIN INSERT OR REPLACE INTO entry_text(entry_id,code_lang,body,deleted) VALUES(NEW.id,NEW.code_lang,substr(COALESCE(NEW.text_content,NEW.preview_text,''),1,{p}),NEW.deleted); END;\
             CREATE TRIGGER entry_text_after_update AFTER UPDATE OF kind,code_lang,text_content,preview_text,deleted ON entries BEGIN DELETE FROM entry_text WHERE entry_id=OLD.id AND NEW.kind!='text'; UPDATE entry_text SET deleted=NEW.deleted, code_lang=NEW.code_lang WHERE entry_id=NEW.id AND NEW.kind='text' AND OLD.kind='text' AND OLD.text_content IS NEW.text_content AND OLD.preview_text IS NEW.preview_text; INSERT OR REPLACE INTO entry_text(entry_id,code_lang,body,deleted) SELECT NEW.id,NEW.code_lang,substr(COALESCE(NEW.text_content,NEW.preview_text,''),1,{p}),NEW.deleted WHERE NEW.kind='text' AND (OLD.kind!='text' OR OLD.text_content IS NOT NEW.text_content OR OLD.preview_text IS NOT NEW.preview_text OR NOT EXISTS (SELECT 1 FROM entry_text WHERE entry_id=NEW.id)); END;\
             CREATE TRIGGER entry_text_after_delete AFTER DELETE ON entries BEGIN DELETE FROM entry_text WHERE entry_id=OLD.id; END;\
             CREATE TRIGGER entry_fts_after_insert AFTER INSERT ON entries WHEN NEW.deleted=0 BEGIN {fts_new},'',({tags_new}); END;\
             CREATE TRIGGER entry_fts_after_update AFTER UPDATE OF deleted,kind,code_lang,pinned,title,preview_text,text_content,file_path,link_url,link_domain,color_value,color_format ON entries BEGIN DELETE FROM entry_fts WHERE rowid=OLD.id; {fts_new},CASE WHEN NEW.kind='image' THEN COALESCE((SELECT o.text FROM ocr_results o WHERE o.entry_id=NEW.id),'') ELSE '' END,({tags_new}) WHERE NEW.deleted=0; END;\
             CREATE TRIGGER entry_fts_after_delete AFTER DELETE ON entries BEGIN DELETE FROM entry_fts WHERE rowid=OLD.id; END;\
             CREATE TRIGGER ocr_after_insert_fts AFTER INSERT ON ocr_results BEGIN DELETE FROM entry_fts WHERE rowid=NEW.entry_id; {fts_ocr_n} END;\
             CREATE TRIGGER ocr_after_update_fts AFTER UPDATE OF text ON ocr_results BEGIN DELETE FROM entry_fts WHERE rowid=NEW.entry_id; {fts_ocr_n} END;\
             CREATE TRIGGER ocr_after_delete_fts AFTER DELETE ON ocr_results BEGIN DELETE FROM entry_fts WHERE rowid=OLD.entry_id; {fts_ocr_o} END;"
        ))?;
        Ok(rebuilt)
    }

    fn rebuild_entries_table(&self) -> Result<()> {
        let q = "SELECT seq FROM sqlite_sequence WHERE name='entries'";
        let seq: Option<i64> = self.conn.query_row(q, [], |r| r.get(0)).optional()?;
        self.conn.execute_batch(&format!("DROP TABLE IF EXISTS entries_rebuild; CREATE TABLE entries_rebuild ({ENTRIES_COLS_DDL}); INSERT INTO entries_rebuild ({ENTRIES_COLS_LIST}) SELECT {ENTRIES_COLS_LIST} FROM entries; DROP TABLE entries; ALTER TABLE entries_rebuild RENAME TO entries;"))?;
        if let Some(seq) = seq {
            let u = "UPDATE sqlite_sequence SET seq=max(seq,?1) WHERE name='entries'";
            self.conn.execute(u, params![seq])?;
        }
        Ok(())
    }

    fn ensure_columns(&self, table: &str, spec: &str) -> Result<()> {
        let have = self.col_names(table)?;
        for (col, def) in spec.split('|').filter_map(|p| p.split_once(':')) {
            if !have.iter().any(|c| c == col) {
                self.conn
                    .execute(&format!("ALTER TABLE {table} ADD COLUMN {col} {def}"), [])?;
            }
        }
        Ok(())
    }
}
