use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

use crate::syntax::CodeLanguage;

macro_rules! simple_enum {
    ($name:ident; $n:literal; $first:ident, $( $v:ident ),+ ; parse $def:ident; $( $($k:literal)|+ => $t:ident ),+) => {
        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
        #[repr(u8)]
        pub enum $name { #[default] $first, $( $v, )* }
        impl $name {
            pub const ALL: [Self; $n] = [ Self::$first, $( Self::$v, )* ];
            pub fn parse(v: &str) -> Self { match v.trim().to_ascii_lowercase().as_str() { $( $($k)|+ => Self::$t, )* _ => Self::$def } }
        }
    };
}
macro_rules! pub_struct {
    ($(#[$m:meta])* $name:ident; $( $(#[$fm:meta])* $f:ident : $t:ty );* $(;)?) => {
        $(#[$m])* pub struct $name { $( $(#[$fm])* pub $f: $t, )* }
    };
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[repr(u8)]
pub enum EntryKind {
    Text,
    Image,
    Link,
    Color,
    File,
    Unknown,
}
impl EntryKind {
    pub fn as_str(&self) -> &'static str {
        ["text", "image", "link", "color", "file", "unknown"][*self as usize]
    }
}
impl fmt::Display for EntryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
impl FromStr for EntryKind {
    type Err = ();
    fn from_str(v: &str) -> Result<Self, ()> {
        const ALL: [EntryKind; 6] = [
            EntryKind::Text,
            EntryKind::Image,
            EntryKind::Link,
            EntryKind::Color,
            EntryKind::File,
            EntryKind::Unknown,
        ];
        Ok(ALL
            .into_iter()
            .find(|k| k.as_str() == v)
            .unwrap_or(Self::Unknown))
    }
}

macro_rules! entry_data_enum {
    ($name:ident, $p:ty) => {
        #[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
        pub enum $name {
            #[default]
            Text,
            Image {
                file_path: $p,
                thumb_path: Option<String>,
                ocr_text: Option<String>,
            },
            Link {
                url: String,
                domain: String,
                icon: String,
            },
            Color {
                value: String,
                format: String,
            },
            File {
                source_app: Option<String>,
            },
            Unknown,
        }
        impl $name {
            pub fn kind(&self) -> EntryKind {
                match self {
                    Self::Text => EntryKind::Text,
                    Self::Image { .. } => EntryKind::Image,
                    Self::Link { .. } => EntryKind::Link,
                    Self::Color { .. } => EntryKind::Color,
                    Self::File { .. } => EntryKind::File,
                    Self::Unknown => EntryKind::Unknown,
                }
            }
        }
    };
}
entry_data_enum!(EntryData, String);
entry_data_enum!(NewEntryData, Option<String>);

pub_struct!(#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)] ClipboardEntry;
    id: i64; content_hash: String; kind: EntryKind; mime_type: String; title: String;
    preview_text: Option<String>; text_content: Option<String>; pinned: bool; copied_at: i64;
    updated_at: i64; last_used_at: Option<i64>; use_count: i64; size_bytes: i64; data: EntryData;
    #[serde(skip)] code_lang: Option<CodeLanguage>);

#[cfg(test)]
impl ClipboardEntry {
    fn test_base(id: i64, kind: EntryKind, mime: &str, title: &str, data: EntryData) -> Self {
        Self {
            id,
            content_hash: "hash".into(),
            kind,
            mime_type: mime.into(),
            title: title.into(),
            preview_text: None,
            text_content: None,
            pinned: false,
            copied_at: 0,
            updated_at: 0,
            last_used_at: None,
            use_count: 0,
            size_bytes: 0,
            data,
            code_lang: None,
        }
    }
    pub fn test_text(id: i64, title: &str) -> Self {
        Self::test_base(id, EntryKind::Text, "text/plain", title, EntryData::Text)
    }
    pub fn test_image(id: i64, file_path: &str) -> Self {
        Self::test_base(
            id,
            EntryKind::Image,
            "image/png",
            "Image",
            EntryData::Image {
                file_path: file_path.into(),
                thumb_path: None,
                ocr_text: None,
            },
        )
    }
    pub fn test_link(id: i64, url: &str, domain: &str) -> Self {
        Self::test_base(
            id,
            EntryKind::Link,
            "text/plain",
            domain,
            EntryData::Link {
                url: url.into(),
                domain: domain.into(),
                icon: "globe".into(),
            },
        )
    }
    pub fn test_color(id: i64, value: &str, format: &str) -> Self {
        Self::test_base(
            id,
            EntryKind::Color,
            "text/plain",
            value,
            EntryData::Color {
                value: value.into(),
                format: format.into(),
            },
        )
    }
    pub fn test_file(id: i64, title: &str, uri_list: Option<&str>) -> Self {
        let mut e = Self::test_base(
            id,
            EntryKind::File,
            "text/uri-list",
            title,
            EntryData::File { source_app: None },
        );
        e.text_content = uri_list.map(str::to_string);
        e.size_bytes = uri_list.map_or(0, str::len) as i64;
        e
    }
}

pub_struct!(#[derive(Clone, Debug, Default)] NewEntry;
    content_hash: String; mime_type: String; title: String; preview_text: Option<String>;
    text_content: Option<String>; size_bytes: i64; data: NewEntryData);
impl NewEntry {
    pub fn new(content_hash: String, mime_type: String, title: String) -> Self {
        Self {
            content_hash,
            mime_type,
            title,
            ..Default::default()
        }
    }
}

pub_struct!(#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)] SecretEntry;
    id: i64; source_entry_id: Option<i64>; alias: String; value: String; created_at: i64;
    updated_at: i64; last_used_at: Option<i64>; use_count: i64);

simple_enum!(EntryFilter; 8; All, Code, Text, Images, Files, Links, Colors, Pinned; parse All;
    "code" => Code, "text" => Text, "images" | "image" => Images, "files" | "file" => Files,
    "links" | "link" => Links, "colors" | "color" => Colors, "pinned" => Pinned);
simple_enum!(SortMode; 5; Default, Recent, Oldest, Type, MostUsed; parse Default;
    "recent" | "newest" => Recent, "oldest" => Oldest, "type" => Type, "most-used" => MostUsed);

#[cfg(test)]
mod tests {
    use super::{EntryFilter, SortMode};

    #[test]
    fn parses_filters_and_sorts() {
        assert_eq!(
            (
                EntryFilter::parse("code"),
                EntryFilter::parse("files"),
                EntryFilter::parse("file")
            ),
            (EntryFilter::Code, EntryFilter::Files, EntryFilter::Files)
        );
        assert_eq!(
            (
                SortMode::parse("default"),
                SortMode::parse("recent"),
                SortMode::parse("newest"),
                SortMode::parse("oldest"),
                SortMode::parse("type"),
                SortMode::parse("most-used"),
                SortMode::parse("x")
            ),
            (
                SortMode::Default,
                SortMode::Recent,
                SortMode::Recent,
                SortMode::Oldest,
                SortMode::Type,
                SortMode::MostUsed,
                SortMode::Default
            )
        );
    }
}
