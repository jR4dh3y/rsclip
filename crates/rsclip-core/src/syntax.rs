use std::{fmt, sync::OnceLock};

use serde::{Deserialize, Serialize};

macro_rules! define_languages {
    ($( $v:ident => ($n:literal, $i:literal, $c:literal, $id:literal) ),* $(,)?) => {
        #[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
        #[repr(u8)]
        pub enum CodeLanguage { $( $v, )* }
        const META: &[(&str, &str, &str, &str)] = &[ $( ($n, $i, $c, $id), )* ];
        impl CodeLanguage {
            pub const ALL: [CodeLanguage; 23] = [ $( Self::$v, )* ];
            pub fn display_name(&self) -> &'static str { META[*self as usize].0 }
            pub fn nerd_icon(&self) -> &'static str { META[*self as usize].1 }
            pub fn nerd_color(&self) -> &'static str { META[*self as usize].2 }
            pub fn sourceview_id(&self) -> &'static str { META[*self as usize].3 }
            pub fn from_sourceview_id(id: &str) -> Option<Self> { Self::ALL.into_iter().find(|l| l.sourceview_id() == id) }
        }
    };
}

define_languages!(
    Rust => ("Rust", "\u{e7a8}", "#dea584", "rust"), Python => ("Python", "\u{e73c}", "#3572A5", "python3"),
    JavaScript => ("JavaScript", "\u{e74e}", "#f1e05a", "js"), TypeScript => ("TypeScript", "\u{e628}", "#3178c6", "typescript"),
    Go => ("Go", "\u{e627}", "#00ADD8", "go"), C => ("C", "\u{e61e}", "#a8b9cc", "c"),
    Cpp => ("C++", "\u{e61d}", "#f34b7d", "cpp"), CSharp => ("C#", "\u{f031b}", "#178600", "c-sharp"),
    Java => ("Java", "\u{e738}", "#b07219", "java"), Html => ("HTML", "\u{e736}", "#e34c26", "html"),
    Css => ("CSS", "\u{e749}", "#563d7c", "css"), Json => ("JSON", "\u{e60b}", "#cbcb41", "json"),
    Yaml => ("YAML", "\u{e601}", "#cb171e", "yaml"), Toml => ("TOML", "\u{e6b2}", "#9c4221", "toml"),
    Sql => ("SQL", "\u{e706}", "#e38c00", "sql"), Shell => ("Shell", "\u{f489}", "#89e051", "sh"),
    Markdown => ("Markdown", "\u{e73e}", "#42a5f5", "markdown"), Php => ("PHP", "\u{e73d}", "#4F5D95", "php"),
    Ruby => ("Ruby", "\u{e739}", "#701516", "ruby"), Lua => ("Lua", "\u{e620}", "#51a0cf", "lua"),
    Xml => ("XML", "\u{e619}", "#0060ac", "xml"), Diff => ("Diff", "\u{e702}", "#41535b", "diff"),
    Docker => ("Dockerfile", "\u{e7b0}", "#2496ed", "docker"),
);

impl fmt::Display for CodeLanguage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.display_name())
    }
}

const MAX_SCAN: usize = 4096;
const KWS: &str = "fn pub let mut impl trait struct enum match unsafe def elif class import from lambda self print package func chan defer go type const var function export interface nullptr end local nil then";
const RS_TYPES: &str = "usize u8 u16 u32 u64 u128 isize i8 i16 i32 i64 bool";
const CSS_PROPS: &str = "display:|margin:|padding:|color:|background:|background-color:|border:|border-radius:|font-size:|font-family:|box-sizing:|align-items:|justify-content:|flex-direction:";
const PY_HEADS: &str = "def |class |if |elif |while |for |try:|except|with |else:|finally:";
const SHEBANGS: &str = "python:1 bash:15 /sh:15 zsh:15 dash:15 node:2 ruby:18 perl:15 php:17";
const SQL_PATS: &str =
    "select ~ from |insert into ~ values|create table ~|update ~ set |alter table ~|delete from ~";

fn ci(h: &str, n: &[u8]) -> bool {
    h.as_bytes()
        .windows(n.len())
        .any(|w| w.eq_ignore_ascii_case(n))
}
fn any(s: &str, pats: &str) -> bool {
    pats.split('|').any(|p| s.contains(p))
}
fn kw_bit(w: &str) -> u64 {
    match w {
        "PY_T" | "True" | "False" | "None" => 1 << 35,
        "BR" => 1 << 36,
        "!BR" => 1 << 37,
        "!CC" => 1 << 38,
        "PYB" => 1 << 39,
        "EQ" => 1 << 40,
        _ if RS_TYPES.split(' ').any(|t| t == w) => 1 << 34,
        _ => KWS.split(' ').position(|k| k == w).map_or(0, |i| 1u64 << i),
    }
}

macro_rules! ret_if { ($( $c:expr => $l:expr );* $(;)?) => { $( if $c { return Some($l); } )* }; }

pub fn detect_code_language(text: &str) -> Option<CodeLanguage> {
    use CodeLanguage as L;
    let tr = text.trim();
    if tr.is_empty() {
        return None;
    }
    let s = &tr[..tr.floor_char_boundary(tr.len().min(MAX_SCAN))];
    let f = s.lines().next().unwrap_or("").trim();
    if let Some(sh) = f.strip_prefix("#!")
        && let Some((_, i)) = SHEBANGS
            .split(' ')
            .filter_map(|x| x.split_once(':'))
            .find(|(p, _)| ci(sh, p.as_bytes()))
    {
        return Some(L::ALL[i.parse::<usize>().unwrap()]);
    }
    ret_if!(
        s.starts_with("diff --git ") || (s.starts_with("--- ") && s.contains("\n+++ ")) || (s.starts_with("@@ -") && s.contains(" @@")) => L::Diff;
        f.starts_with("FROM ") || (s.contains("\nFROM ") && any(s, "\nRUN |\nCOPY ")) => L::Docker;
        s.starts_with("<?php") => L::Php;
        f.starts_with("<?xml") => L::Xml;
        ci(f, b"<!doctype html") || f.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("<html")) || s.contains("<html") || (s.contains("<div") && s.contains("</div>")) || (s.contains("<span") && s.contains("</span>")) => L::Html;
        ((tr.starts_with('{') && tr.ends_with('}')) || (tr.starts_with('[') && tr.ends_with(']'))) && s.contains(':') && if tr.len() <= MAX_SCAN { serde_json::from_str::<serde_json::Value>(tr).is_ok() } else { json_large_prefix(s) } => L::Json;
        s.starts_with('[') && s.contains("]\n") && s.contains('=') && if tr.len() <= MAX_SCAN { toml::from_str::<toml::Value>(tr).is_ok() } else { toml_header_assignment(s) } => L::Toml;
        s.bytes().any(|b| b";(\n".contains(&b)) && s.lines().any(|l| { let t = l.trim_start(); ["select ", "insert into ", "create table ", "update ", "alter table ", "delete from ", "with "].iter().any(|k| t.len() >= k.len() && t.as_bytes()[..k.len()].eq_ignore_ascii_case(k.as_bytes())) }) && SQL_PATS.split('|').any(|p| { let (a, b) = p.split_once('~').unwrap(); ci(s, a.as_bytes()) && (b.is_empty() || ci(s, b.as_bytes())) }) => L::Sql;
        s.contains('{') && s.contains('}') && CSS_PROPS.split('|').filter(|p| s.contains(p)).count() >= 2 => L::Css;
        { let (h, b, l) = (s.lines().any(|l| l.starts_with('#') && any(l.get(..4).unwrap_or(l), "# |## |### ")), s.lines().filter(|l| any(l.trim_start().get(..2).unwrap_or(""), "- |* ")).count() >= 2, s.contains("](") && any(s, "http://|https://")); (h && (s.contains("```") || l || b)) || (s.contains("```") && (l || b)) } => L::Markdown;
    );
    score_code(s).or_else(|| detect_yaml(s).then_some(L::Yaml))
}

fn json_large_prefix(s: &str) -> bool {
    let rest = s[1..].trim_start();
    let b = rest.as_bytes();
    matches!(b.first(), Some(b'"' | b'{' | b'[' | b'-' | b'0'..=b'9'))
        || rest.starts_with("true")
        || rest.starts_with("false")
        || rest.starts_with("null")
}

fn toml_header_assignment(s: &str) -> bool {
    let mut header = false;
    for line in s.lines() {
        let t = line.trim();
        if !header {
            let inner = t.trim_start_matches('[').trim_end_matches(']').trim();
            header = t.starts_with('[')
                && t.ends_with(']')
                && !inner.is_empty()
                && !inner.contains(['[', ']'])
                && inner
                    .trim_matches('"')
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b));
            continue;
        }
        let Some((k, v)) = t.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if !k.is_empty()
            && !v.trim().is_empty()
            && k.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
        {
            return true;
        }
    }
    false
}

fn detect_yaml(s: &str) -> bool {
    if !s.contains('\n') || s.bytes().any(|b| b"{};".contains(&b)) {
        return false;
    }
    let (mut kv, mut ind) = (0usize, false);
    for line in s.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') || t == "---" || t == "..." {
            continue;
        }
        ind |= line.starts_with("  ");
        if t.starts_with("- ") {
            continue;
        }
        let Some((k, r)) = t.split_once(':') else {
            return false;
        };
        let ok = !k.is_empty()
            && k.len() <= 64
            && k.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b));
        if !ok || (!r.is_empty() && !r.starts_with(' ')) {
            return false;
        }
        kv += 1;
    }
    kv >= 3 && (ind || s.starts_with("---\n"))
}

const SCORE_IDX: [usize; 12] = [0, 1, 3, 2, 4, 6, 5, 8, 7, 15, 18, 19];
type Rule = (usize, i32, u64, u64, &'static str, &'static str);
struct RuleTable {
    kw: [[i32; 36]; 12],
    rules: Vec<Rule>,
}

fn rules() -> &'static RuleTable {
    static T: OnceLock<RuleTable> = OnceLock::new();
    T.get_or_init(|| {
        let mut kw = [[0i32; 36]; 12];
        for (l, rest) in "0:fn=5,pub=4,let=3,mut=4,impl=5,trait=5,unsafe=3;1:def=6,class=5,elif=5,lambda=4,self=3;2:interface=6;3:function=4;4:package=6,func=5,chan=5,defer=5;5:nullptr=5".split(';').filter_map(|p| p.split_once(':')) {
            let li: usize = l.parse().unwrap();
            for (w, wt) in rest.split(',').filter_map(|i| i.split_once('=')) {
                kw[li][kw_bit(w).trailing_zeros() as usize] = wt.parse().unwrap();
            }
        }
        kw[0][34] = 4;
        let mask = |s: &str| s.split('+').filter(|x| !x.is_empty()).fold(0, |m, w| m | kw_bit(w));
        let raw = "0~4~~~-> Option<|-> Result<|Ok(|Err(|Vec<|BinaryHeap::|HashMap<|Arc<|Rc<|Box<;;0~2~~~::;;0~5~~~println!|eprintln!|format!|vec!|panic!|dbg!|assert!;;0~5~~~use std::|use core::|use crate::;;0~6~~~#[derive(|#[inline]|#[test];;1~4~~~else:;;1~6~~~if __name__ == '__main__':|if __name__ == \"__main__\":;;1~5~~~is None|is not None;;1~5~~~int(input())|input().split()|sys.stdin|bisect.;;2~5~~~: string|: number|: boolean|: any|as const;;3~5~~~console.log(;;3~3~~~=>;;4~5~~~:=;;4~5~~~fmt.Println|fmt.Printf;;5~6~~~std::;;5~6~~~cout <<|cin >>;;5~6~~~template <|template<;;6~6~~~#include <|#include \";;6~4~~~#define ;;6~5~~~int main(|int main ();;7~3~~~public class ;;7~6~~~public static void main;;7~6~~~System.out.println;;8~3~~~public class ;;8~4~~~public static void main;;8~6~~~using System;|namespace ;;8~6~~~Console.WriteLine;;9~4~~~sudo |chmod ;;9~2~~~echo ;;9~4~~~curl & | | -;;9~4~~~export &=;;9~5~~~if [ &then|fi;;10~5~~~attr_accessor ;;10~3~~~puts ;;0~4~struct~pub+BR~;;0~4~enum~pub+BR~;;0~5~match~~=>;;1~2~~import+from~;;1~3~print~~(;;1~6~PYB~~;;1~3~PY_T+!BR~~;;1~3~!CC~~ // |// 2;;3~2~~const+let+var~;;3~2~~export+import~;;4~4~go+func~~;;4~5~type~~struct {;;10~5~def+end~~;;11~5~local~function+EQ~;;11~4~nil+then~~";
        let rules = raw.split(";;").map(|r| {
            let p: Vec<_> = r.splitn(5, '~').collect();
            let (a, b) = p[4].split_once('&').unwrap_or((p[4], ""));
            (p[0].parse().unwrap(), p[1].parse().unwrap(), mask(p[2]), mask(p[3]), a, b)
        }).collect();
        RuleTable { kw, rules }
    })
}

fn score_code(text: &str) -> Option<CodeLanguage> {
    let b = text.as_bytes();
    if !b.iter().any(|c| b"{};()[]=<>$:#".contains(c)) {
        return None;
    }
    let braces = b.contains(&b'{') && b.contains(&b'}');
    let (mut kw, mut c_cmt, mut h_cmt, mut py_blk, mut semis) = (0u64, false, false, false, 0u32);
    for t in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        c_cmt |= t.starts_with("//") || t.starts_with("/*") || t.starts_with('*');
        let ah = t.starts_with("#include") || t.starts_with("#define") || t.starts_with("#[");
        h_cmt |= t.starts_with('#') && !ah && !t.starts_with("#!");
        semis += u32::from(t.ends_with(';'));
        py_blk |= (t.ends_with(':') && PY_HEADS.split('|').any(|p| t.starts_with(p)))
            || t.contains("else:")
            || (!braces && any(t, "while |elif ") && t.contains(':'));
        let (lb, mut i) = (t.as_bytes(), 0usize);
        let is_pkg = t.strip_prefix("package ").is_some_and(|r| {
            let r = r.split("//").next().unwrap_or("").trim();
            !r.is_empty() && r.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        });
        if is_pkg {
            kw |= kw_bit("package");
        }
        let py_from = t.starts_with("from ") && t.contains(" import ");
        let py_imp = t.starts_with("import ") || py_from;
        let ln_cls = any(t, "class ")
            && (t.starts_with("class ")
                || any(t, "public class |export class |abstract class |data class "));
        let ln_def = t.starts_with("def ") || t.starts_with("async def ");
        while i < lb.len() {
            let c = lb[i];
            if c == b'"' || c == b'\'' {
                i += 1;
                while i < lb.len() && lb[i] != c {
                    i += 1 + usize::from(lb[i] == b'\\' && i + 1 < lb.len());
                }
                i += usize::from(i < lb.len());
            } else if (c == b'/' && lb.get(i + 1) == Some(&b'/')) || (c == b'#' && !ah) {
                break;
            } else if c.is_ascii_alphanumeric() || c == b'_' {
                let st = i;
                while i < lb.len() && (lb[i].is_ascii_alphanumeric() || lb[i] == b'_') {
                    i += 1;
                }
                let hyph = (st > 0 && lb[st - 1] == b'-') || lb.get(i) == Some(&b'-');
                if !hyph && i - st <= 10 {
                    let w = &t[st..i];
                    let ok_w = match w {
                        "package" => false,
                        "from" => py_from,
                        "import" => py_imp,
                        "class" => ln_cls,
                        "def" => ln_def,
                        "pub" => t.starts_with("pub ") || t.starts_with("pub("),
                        "let" | "const" | "var" => {
                            t.contains('=') || t.contains(':') || t.contains("mut ")
                        }
                        "self" => lb.get(i).is_some_and(|ch| b".,):=".contains(ch)),
                        "interface" => {
                            braces
                                || t.starts_with("interface ")
                                || t.starts_with("export interface ")
                        }
                        "function" => t.contains('(') || braces,
                        _ => true,
                    };
                    if ok_w {
                        kw |= kw_bit(w);
                    }
                }
            } else {
                i += 1;
            }
        }
    }
    let (mut sc, tbl) = ([0i32; 12], rules());
    let f = kw
        | (u64::from(braces) << 36)
        | (u64::from(!braces) << 37)
        | (u64::from(!c_cmt) << 38)
        | (u64::from(py_blk) << 39)
        | (u64::from(b.contains(&b'=')) << 40);
    let gj = !py_blk && kw & ((1 << 10) | 1) == 0;
    let jc = gj && kw & (1 << 18) == 0;
    let py = !(c_cmt
        || (braces && (semis >= 2 || any(text, "fn |pub |void |int |namespace |interface "))));
    let rs = !py_blk && kw & ((1 << 10) | (1 << 11) | (1 << 18)) == 0;
    let ok = [
        rs,
        py,
        jc,
        jc,
        gj,
        jc,
        jc,
        gj,
        gj,
        !braces && !py_blk,
        !c_cmt && !braces,
        !c_cmt && !py_blk,
    ];
    let mut m = kw;
    while m != 0 {
        let bit = m.trailing_zeros() as usize;
        m &= m - 1;
        for l in 0..12 {
            if ok[l] {
                sc[l] += tbl.kw[l][bit];
            }
        }
    }
    for &(l, w, all, opt, a, b) in &tbl.rules {
        if ok[l]
            && f & all == all
            && (opt == 0 || f & opt != 0)
            && (a.is_empty() || any(text, a))
            && (b.is_empty() || any(text, b))
        {
            sc[l] += w;
        }
    }
    sc[0] += i32::from(sc[0] > 0) * (i32::from(c_cmt) * 2 + i32::from(braces) * 2);
    sc[1] += i32::from(sc[1] > 0 && h_cmt) * 2;
    if ok[3] {
        sc[2] += sc[3];
    }
    if ok[6] {
        sc[5] += sc[6];
        sc[6] += i32::from(text.contains("printf(")) * 4;
    }
    let mut r = std::array::from_fn::<_, 12, _>(|i| (sc[i], CodeLanguage::ALL[SCORE_IDX[i]]));
    r.sort_by_key(|x| std::cmp::Reverse(x.0));
    let ((top, win), (sec, run)) = (r[0], r[1]);
    if top < 4 {
        return None;
    }
    if top == sec {
        use CodeLanguage as L;
        return match (win, run) {
            (L::TypeScript, L::JavaScript) | (L::JavaScript, L::TypeScript) => {
                Some(if sc[2] >= sc[3] {
                    L::TypeScript
                } else {
                    L::JavaScript
                })
            }
            (L::Cpp, L::C) | (L::C, L::Cpp) => Some(if sc[5] > sc[6] { L::Cpp } else { L::C }),
            _ => None,
        };
    }
    (top >= 7 || top - sec >= 2).then_some(win)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_all_major_languages_and_rejects_prose() {
        assert_eq!(
            detect_code_language("#!/bin/bash\necho 'hi'"),
            Some(CodeLanguage::Shell)
        );
        assert_eq!(
            detect_code_language("#!/usr/bin/env python3\nprint('hi')"),
            Some(CodeLanguage::Python)
        );
        assert_eq!(
            detect_code_language(
                "fn main() {\n    let mut count = 0;\n    println!(\"count: {count}\");\n}"
            ),
            Some(CodeLanguage::Rust)
        );
        assert_eq!(
            detect_code_language(
                "def calculate_total(items):\n    return sum(item.price for item in items)"
            ),
            Some(CodeLanguage::Python)
        );
        assert_eq!(
            detect_code_language(
                "package main\n\nimport \"fmt\"\n\nfunc main() {\n    x := 42\n    fmt.Println(x)\n}"
            ),
            Some(CodeLanguage::Go)
        );
        assert_eq!(
            detect_code_language(
                "interface UserProfile {\n    id: string;\n    active: boolean;\n}\nexport const getUser = async (id: string) => {\n    console.log(id);\n};"
            ),
            Some(CodeLanguage::TypeScript)
        );
        assert!(matches!(
            detect_code_language(
                "#include <stdio.h>\n\nint main() {\n    printf(\"Hello\\n\");\n    return 0;\n}"
            ),
            Some(CodeLanguage::C | CodeLanguage::Cpp)
        ));
        assert_eq!(
            detect_code_language(
                "#include <iostream>\n\nint main() {\n    std::cout << \"Hello\" << std::endl;\n    return 0;\n}"
            ),
            Some(CodeLanguage::Cpp)
        );
        assert_eq!(
            detect_code_language(
                "{\n  \"name\": \"rsclip\",\n  \"version\": \"0.1.17\",\n  \"active\": true\n}"
            ),
            Some(CodeLanguage::Json)
        );
        assert_eq!(
            detect_code_language(
                "<!DOCTYPE html>\n<html>\n<body>\n  <div class=\"container\">\n    <p>Hello world</p>\n  </div>\n</body>\n</html>"
            ),
            Some(CodeLanguage::Html)
        );
        assert_eq!(
            detect_code_language(
                "diff --git a/src/main.rs b/src/main.rs\n--- a/src/main.rs\n+++ a/src/main.rs\n@@ -1,3 +1,4 @@"
            ),
            Some(CodeLanguage::Diff)
        );
        assert_eq!(
            detect_code_language(
                "FROM rust:1.95-alpine\nWORKDIR /app\nCOPY . .\nRUN cargo build --release"
            ),
            Some(CodeLanguage::Docker)
        );
        assert_eq!(
            detect_code_language(
                "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: rsclip\nspec:\n  replicas: 3\n"
            ),
            Some(CodeLanguage::Yaml)
        );
        assert_eq!(
            detect_code_language(
                "low = 0\nhigh = n - 1\n\nwhile low < high:\n    mid = (low + high) // 2\n    if nums[mid] > nums[high]:\n        low = mid + 1\n    else:\n        high = mid\n\nprint(low)"
            ),
            Some(CodeLanguage::Python)
        );
        assert_eq!(
            detect_code_language(
                "low = 0 high = n - 1 while low < high: mid = (low + high) // 2 if nums[mid] > nums[high]: low = mid + 1 else: high = mid print(low)"
            ),
            Some(CodeLanguage::Python)
        );
        assert_eq!(
            detect_code_language("fn add(a: i32, b: i32) -> i32 {\n    a + b\n}"),
            Some(CodeLanguage::Rust)
        );
        assert_eq!(
            detect_code_language("def add(a, b):\n    return a + b"),
            Some(CodeLanguage::Python)
        );
        assert_ne!(
            detect_code_language("// C++ or Rust\nint x = 10;\nwhile (x > 0) {\n    x--;\n}"),
            Some(CodeLanguage::Python)
        );
        assert_eq!(
            detect_code_language(
                "Hey Radhey, make sure we meet at 3pm today for the design review. Let me know if that works!"
            ),
            None
        );
        assert_eq!(
            detect_code_language("This is a simple note without any code or brackets or keywords."),
            None
        );
        assert_eq!(
            detect_code_language(
                "Let me know if you can meet while I am in town for the conference. We can talk about rust."
            ),
            None
        );
        assert_eq!(
            detect_code_language("Meeting note 42: follow up with the team about the release plan"),
            None
        );
    }

    #[test]
    fn python_block_does_not_require_a_tilde() {
        assert_eq!(
            detect_code_language("if ready:\n    do_work()"),
            Some(CodeLanguage::Python)
        );
    }

    #[test]
    fn large_structured_documents_stay_highlighted() {
        let toml = format!("[settings]\nname = \"{}\"\n", "x".repeat(6_000));
        assert!(toml.len() > MAX_SCAN);
        assert_eq!(detect_code_language(&toml), Some(CodeLanguage::Toml));
        let json = format!("[0, {{\"k\": \"{}\"}}]", "y".repeat(6_000));
        assert!(json.len() > MAX_SCAN);
        assert_eq!(detect_code_language(&json), Some(CodeLanguage::Json));
    }

    #[test]
    fn sourceview_id_round_trips_all_languages() {
        for lang in CodeLanguage::ALL {
            assert_eq!(
                CodeLanguage::from_sourceview_id(lang.sourceview_id()),
                Some(lang)
            );
        }
    }
}
