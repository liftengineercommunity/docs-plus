//! Markdown 先頭の frontmatter（YAML）の読み書き（SPEC 5.1）。docs- の frontmatter.rs から移植した。
//!
//! - docs+ の項目は title / tags / summary（必須）と related / sources / status（任意）。
//! - `updated` は持たない（git の最終コミット日時から導出する）。docs- の `project` / `date` / `checked` も持たない。
//! - 書き直すときは、知らない項目も元の順で後ろに残す（人間が足した項目が AI の更新で消えないように）。

use indexmap::IndexMap;
use serde_json::Value;

use crate::rules;

/// frontmatter の中身（キーの順を保つ）。
pub type Mapping = IndexMap<String, Value>;

/// docs+ が意味を知っている項目。書くときはこの順に並べる。
pub const KNOWN_KEYS: [&str; 6] = ["title", "tags", "summary", "status", "related", "sources"];

/// `status` の値: ふだんの検索から外す（OPEN_DECISIONS #14）。
pub const STATUS_ARCHIVED: &str = "archived";

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Meta {
    pub title: String,
    pub tags: Vec<String>,
    pub summary: String,
    /// `archived` なら、ふだんの検索から外す
    pub status: Option<String>,
    pub related: Vec<String>,
    pub sources: Vec<String>,
}

impl Meta {
    pub fn archived(&self) -> bool {
        self.status.as_deref() == Some(STATUS_ARCHIVED)
    }
}

#[derive(Debug, Clone)]
pub struct Parsed {
    pub meta: Meta,
    /// frontmatter を除いた本文
    pub body: String,
    /// frontmatter をそのまま読んだもの（書き直すときに知らない項目を残すため）
    pub raw: Mapping,
    /// 検証で見つかった問題（人間・AI に見せる）
    pub issues: Vec<String>,
}

/// `---` で囲まれた frontmatter と本文に分ける。frontmatter が無ければ None。
pub fn split(content: &str) -> Option<(&str, &str)> {
    let c = content.strip_prefix('\u{feff}').unwrap_or(content);
    let rest = c
        .strip_prefix("---\n")
        .or_else(|| c.strip_prefix("---\r\n"))?;
    let mut pos = 0;
    for line in rest.split_inclusive('\n') {
        let t = line.trim_end_matches(['\n', '\r']);
        if t == "---" || t == "..." {
            return Some((&rest[..pos], &rest[pos + line.len()..]));
        }
        pos += line.len();
    }
    None
}

fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn string_field(map: &Mapping, key: &str) -> Option<String> {
    map.get(key).and_then(scalar).filter(|s| !s.is_empty())
}

fn list_field(map: &Mapping, key: &str) -> Option<Vec<String>> {
    match map.get(key)? {
        Value::Array(seq) => Some(
            seq.iter()
                .filter_map(scalar)
                .filter(|s| !s.is_empty())
                .collect(),
        ),
        Value::Null => Some(Vec::new()),
        v => scalar(v).map(|s| vec![s]),
    }
}

/// YAML を読む。空なら空の Mapping。
fn read_yaml(yaml: &str) -> Result<Mapping, String> {
    if yaml.trim().is_empty() {
        return Ok(Mapping::new());
    }
    // Value 経由だとキーの順が失われるので、先に IndexMap として読む
    match serde_saphyr::from_str::<Option<Mapping>>(yaml) {
        Ok(m) => Ok(m.unwrap_or_default()),
        Err(e) => match serde_saphyr::from_str::<Value>(yaml) {
            Ok(_) => Err("frontmatter が key: value の形ではありません".into()),
            Err(_) => Err(format!("frontmatter を読めません: {e}")),
        },
    }
}

/// 文書を読む。必須項目が欠けていても索引から漏らさないよう、補ったうえで `issues` に記録する。
///
/// - `file_stem`: title が無いときの代わり
pub fn parse(content: &str, file_stem: &str) -> Parsed {
    let mut issues = Vec::new();
    let (map, body) = match split(content) {
        Some((yaml, body)) => match read_yaml(yaml) {
            Ok(m) => (m, body),
            Err(e) => {
                issues.push(e);
                (Mapping::new(), body)
            }
        },
        None => {
            issues.push("frontmatter がありません".to_string());
            (
                Mapping::new(),
                content.strip_prefix('\u{feff}').unwrap_or(content),
            )
        }
    };

    let title = string_field(&map, "title").unwrap_or_else(|| {
        issues.push("title がありません".to_string());
        first_heading(body).unwrap_or_else(|| file_stem.to_string())
    });

    // タグは正規化して索引に入れる（Tauri と tauri を同じタグにする）
    let tags = rules::normalize_tags(&list_field(&map, "tags").unwrap_or_else(|| {
        issues.push("tags がありません".to_string());
        Vec::new()
    }));

    let summary = string_field(&map, "summary").unwrap_or_else(|| {
        issues.push("summary がありません".to_string());
        String::new()
    });
    issues.extend(rules::summary_problem(&summary));
    for hit in rules::find_secrets("文書", content) {
        issues.push(format!("秘密情報らしき文字列があります: {hit}"));
    }

    Parsed {
        meta: Meta {
            title,
            tags,
            summary,
            status: string_field(&map, "status"),
            related: list_field(&map, "related").unwrap_or_default(),
            sources: list_field(&map, "sources").unwrap_or_default(),
        },
        body: body.to_string(),
        raw: map,
        issues,
    }
}

fn first_heading(body: &str) -> Option<String> {
    body.lines()
        .find_map(|l| l.strip_prefix("# "))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// frontmatter を組み立てる。既知の項目を決まった順に並べ、知らない項目は元の順で後ろに残す。
pub fn build_mapping(meta: &Meta, original: Option<&Mapping>) -> Mapping {
    let s = |v: &str| Value::String(v.to_string());
    let seq = |v: &[String]| Value::Array(v.iter().map(|x| s(x)).collect());
    let mut m = Mapping::new();
    m.insert("title".into(), s(meta.title.trim()));
    m.insert("tags".into(), seq(&meta.tags));
    m.insert("summary".into(), s(meta.summary.trim()));
    if let Some(st) = &meta.status {
        m.insert("status".into(), s(st));
    }
    if !meta.related.is_empty() {
        m.insert("related".into(), seq(&meta.related));
    }
    if !meta.sources.is_empty() {
        m.insert("sources".into(), seq(&meta.sources));
    }
    if let Some(orig) = original {
        for (k, v) in orig {
            if !KNOWN_KEYS.contains(&k.as_str()) {
                m.insert(k.clone(), v.clone());
            }
        }
    }
    m
}

/// 改行を LF にそろえる。`\r\n` を先に `\n` にしてから、残った単独の `\r` を `\n` にする。
fn normalize_line_endings(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// frontmatter と本文から文書の内容を作る。
///
/// 本文の改行は LF にそろえる（#64）。docs+ は blob を `hash-object --stdin` で作るので
/// `.gitattributes` の `eol=lf` が効かず、受け取った CRLF の本文がそのまま commit・push されるため。
/// frontmatter は serde_saphyr が `\r` をエスケープして書くので、生の `\r` が入るのは本文だけ。
pub fn compose(mapping: &Mapping, body: &str) -> Result<String, String> {
    let yaml =
        serde_saphyr::to_string(mapping).map_err(|e| format!("frontmatter を書けません: {e}"))?;
    let body = normalize_line_endings(body);
    let body = body.trim_start_matches('\n');
    let mut out = format!("---\n{}", yaml);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out += "---\n\n";
    out += body;
    if !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_frontmatter() {
        let src = "---\ntitle: T\ntags: [a, B]\nsummary: S\nrelated: [x.md]\nsources:\n  - https://example.com/1\n---\n# body\n";
        let p = parse(src, "stem");
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        assert_eq!(p.meta.title, "T");
        assert_eq!(p.meta.tags, vec!["a", "b"]);
        assert_eq!(p.meta.related, vec!["x.md"]);
        assert_eq!(p.meta.sources, vec!["https://example.com/1"]);
        assert!(!p.meta.archived());
        assert_eq!(p.body, "# body\n");
    }

    #[test]
    fn falls_back_without_frontmatter() {
        let p = parse("# 見出し\n本文", "stem");
        assert_eq!(p.meta.title, "見出し");
        assert!(!p.issues.is_empty());
    }

    #[test]
    fn reports_broken_yaml() {
        let p = parse("---\ntitle: [壊れ\n---\n本文", "stem");
        assert!(
            p.issues.iter().any(|i| i.contains("読めません")),
            "{:?}",
            p.issues
        );
        assert_eq!(p.meta.title, "stem");
    }

    #[test]
    fn handles_crlf() {
        let p = parse(
            "---\r\ntitle: T\r\ntags: [a]\r\nsummary: S\r\n---\r\nbody",
            "s",
        );
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        assert_eq!(p.body, "body");
    }

    #[test]
    fn rejects_non_mapping() {
        let p = parse("---\n- a\n- b\n---\n本文", "stem");
        assert!(
            p.issues.iter().any(|i| i.contains("key: value")),
            "{:?}",
            p.issues
        );
    }

    #[test]
    fn archived_status() {
        let p = parse(
            "---\ntitle: T\ntags: [a]\nsummary: S\nstatus: archived\n---\n",
            "s",
        );
        assert!(p.meta.archived());
    }

    #[test]
    fn rewrite_keeps_unknown_keys_and_roundtrips() {
        let src = "---\nowner: moto\ntitle: 古い\ntags: [a]\nsummary: S\nreviewed: 2026-12-01\n---\n本文\n";
        let p = parse(src, "s");
        let mut meta = p.meta.clone();
        meta.title = "新しい".into();
        let out = compose(&build_mapping(&meta, Some(&p.raw)), &p.body).unwrap();
        let again = parse(&out, "s");
        assert!(again.issues.is_empty(), "{:?}\n{out}", again.issues);
        assert_eq!(again.meta.title, "新しい");
        // compose は frontmatter の後に空行を1つ入れる（読み直しても増えない）
        assert_eq!(again.body, "\n本文\n");
        let twice = compose(&build_mapping(&again.meta, Some(&again.raw)), &again.body).unwrap();
        assert_eq!(twice, out);
        let keys: Vec<&str> = again.raw.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["title", "tags", "summary", "owner", "reviewed"]);
    }

    #[test]
    fn compose_normalizes_crlf_and_lone_cr_in_body() {
        let meta = Meta {
            title: "T".into(),
            tags: vec!["a".into()],
            summary: "S".into(),
            ..Default::default()
        };
        let mapping = build_mapping(&meta, None);
        let out = compose(&mapping, "\r\n一行目\r\n二行目\r三行目\r\n").unwrap();
        // CRLF と単独の CR は LF になる。先頭の改行は今までどおり除く
        assert!(!out.contains('\r'), "{out:?}");
        assert!(out.ends_with("---\n\n一行目\n二行目\n三行目\n"), "{out:?}");
        assert_eq!(out, compose(&mapping, "一行目\n二行目\n三行目\n").unwrap());
    }

    #[test]
    fn compose_of_crlf_document_is_lf_and_idempotent() {
        // 全体が CRLF の文書。frontmatter の値にはエスケープした \r も入れる
        let src = "---\r\ntitle: T\r\ntags: [a]\r\nsummary: S\r\nmemo: \"x\\r\\ny\"\r\n---\r\n本文\r\n続き\r\n";
        let p = parse(src, "s");
        assert!(p.issues.is_empty(), "{:?}", p.issues);
        let out = compose(&build_mapping(&p.meta, Some(&p.raw)), &p.body).unwrap();
        assert!(!out.contains('\r'), "{out:?}");
        assert!(out.ends_with("---\n\n本文\n続き\n"), "{out:?}");
        let again = parse(&out, "s");
        // 値の \r はエスケープのまま残る（生の \r にはならない）
        assert_eq!(again.raw["memo"], Value::String("x\r\ny".into()));
        let twice = compose(&build_mapping(&again.meta, Some(&again.raw)), &again.body).unwrap();
        assert_eq!(twice, out);
    }
}
