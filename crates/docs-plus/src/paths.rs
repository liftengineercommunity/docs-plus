//! 文書パスの検証と、本文からの章の取り出し（docs- の docs.rs・audit.rs の一部から移植）。
//!
//! 文書の ID は「文書フォルダからの相対パス」（例: `ops/oncall.md`）。パスは AI の入力なので、
//! 検証はプロンプトインジェクション対策も兼ねる（SPEC 5.8）。

use std::path::{Component, Path, PathBuf};

use crate::error::{Error, Result};

/// 文書パスの検証: 文書フォルダからの相対パスで、`.md` で終わり、外に出ないこと。
/// `.` で始まるフォルダ・ファイル（`.git`・`.docs-plus` など）は文書にしない。
pub fn validate_doc_path(path: &str) -> Result<()> {
    let bad = |why: &str| {
        Err(Error::invalid(format!(
            "文書パスが不正です（{why}）: {path}"
        )))
    };
    let p = Path::new(path);
    if path.is_empty() || p.is_absolute() || path.contains('\\') || path.starts_with('/') {
        return bad("文書フォルダからの相対パスにしてください");
    }
    if p.components().any(|c| !matches!(c, Component::Normal(_))) {
        return bad("`..` や `.` は使えません");
    }
    if !path.to_lowercase().ends_with(".md") {
        return bad(".md で終わる必要があります");
    }
    if path.split('/').any(|seg| seg.starts_with('.')) {
        return bad("`.` で始まるフォルダ・ファイルは文書にできません");
    }
    if path.chars().any(|c| c.is_control()) {
        return bad("制御文字は使えません");
    }
    Ok(())
}

/// 本文から、見出し `name` の節（次の同じか上の階層の見出しの前まで）を取り出す。
pub fn extract_section(body: &str, name: &str) -> Option<String> {
    let want = name.trim().trim_start_matches('#').trim().to_lowercase();
    let heading = |line: &str| -> Option<(usize, String)> {
        let level = line.chars().take_while(|c| *c == '#').count();
        if level == 0 || level > 6 || !line[level..].starts_with(' ') {
            return None;
        }
        Some((
            level,
            line[level..]
                .trim()
                .trim_end_matches('#')
                .trim()
                .to_lowercase(),
        ))
    };
    let lines: Vec<&str> = body.lines().collect();
    let mut in_code = false;
    let mut start: Option<(usize, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        let Some((level, text)) = heading(line) else {
            continue;
        };
        match start {
            None if text == want => start = Some((i, level)),
            Some((s, l)) if level <= l => return Some(lines[s..i].join("\n")),
            _ => {}
        }
    }
    start.map(|(s, _)| lines[s..].join("\n"))
}

/// 文書 `from` の中のリンク先 `target` を、文書フォルダからの相対パスにする。外に出るなら None。
/// `/` で始まるリンクは文書フォルダの直下から数える。
pub fn resolve_link(from: &str, target: &str) -> Option<String> {
    let base: PathBuf = if let Some(abs) = target.strip_prefix('/') {
        PathBuf::from(abs)
    } else {
        Path::new(from)
            .parent()
            .unwrap_or(Path::new(""))
            .join(target)
    };
    let mut parts: Vec<String> = Vec::new();
    for c in base.components() {
        match c {
            Component::Normal(p) => parts.push(p.to_string_lossy().into_owned()),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// パスが `folder` 以下にあるか（`folder` は前後の `/` を無視する。空なら常に true）。
pub fn in_folder(path: &str, folder: &str) -> bool {
    let folder = folder.trim_matches('/');
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_paths() {
        assert!(validate_doc_path("ops/oncall.md").is_ok());
        assert!(validate_doc_path("決済/エラー.md").is_ok());
        for bad in [
            "",
            "/etc/passwd.md",
            "../x.md",
            "a/../../x.md",
            "a/./x.md",
            "x.txt",
            ".docs-plus/decisions/a.md",
            "a/.git/x.md",
            "a\\b.md",
        ] {
            assert!(validate_doc_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn extracts_sections() {
        let body =
            "# 全体\n前置き\n## 手順\n1. a\n### 細かい\nb\n## 注意\nc\n```\n## コード内\n```\n";
        assert_eq!(
            extract_section(body, "手順").unwrap(),
            "## 手順\n1. a\n### 細かい\nb"
        );
        assert_eq!(
            extract_section(body, "## 注意").unwrap(),
            "## 注意\nc\n```\n## コード内\n```"
        );
        assert!(extract_section(body, "コード内").is_none());
        assert!(extract_section(body, "無い").is_none());
    }

    #[test]
    fn resolves_links() {
        assert_eq!(
            resolve_link("ops/a.md", "b.md").as_deref(),
            Some("ops/b.md")
        );
        assert_eq!(
            resolve_link("ops/a.md", "../spec/c.md").as_deref(),
            Some("spec/c.md")
        );
        assert_eq!(
            resolve_link("ops/a.md", "/spec/c.md").as_deref(),
            Some("spec/c.md")
        );
        assert_eq!(resolve_link("a.md", "../../x.md"), None);
    }

    #[test]
    fn folder_filter() {
        assert!(in_folder("ops/a.md", "ops"));
        assert!(in_folder("ops/a.md", "/ops/"));
        assert!(!in_folder("opsx/a.md", "ops"));
        assert!(in_folder("a.md", ""));
    }
}
