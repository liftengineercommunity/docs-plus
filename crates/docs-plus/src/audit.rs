//! 機械的な監査（SPEC 5.6 の `docs+ audit`）。docs- の audit.rs から移植した。LLM は使わない。
//!
//! - frontmatter・summary・秘密情報の問題（索引の issues）と、索引に入れられなかった文書
//! - related の参照切れ
//! - 本文中の相対リンクのリンク切れ。docs- は .md だけを見ていたが、docs+ はリポジトリの中の
//!   ファイル（画像・ソースコードなど）へのリンクも確かめる。URL（sources を含む）は対象外
//! - タグの表記ゆれ
//!
//! PR の CI で走らせるときは、その PR の HEAD を調べる（`--ref HEAD`）。

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::config::Config;
use crate::error::{Code, Error, Result};
use crate::index::Index;
use crate::{paths, rules};

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    /// 対象の文書（タグの表記ゆれのように文書をまたぐものは空）
    pub path: String,
    /// issue / skipped / related / link / tag_variant
    pub kind: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditReport {
    /// 調べたコミット
    pub commit: Option<String>,
    pub doc_count: usize,
    pub findings: Vec<Finding>,
}

impl AuditReport {
    pub fn ok(&self) -> bool {
        self.findings.is_empty()
    }
}

static MD_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\]\(\s*<?([^)\s>]+)>?(?:\s+[^)]*)?\)").expect("リンクのパターン")
});

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// 本文から相対リンクを取り出す（URL・ページ内リンク・コードブロックの中は除く）。
/// 返り値は（書かれたままのリンク, `#` と `?` を除いてデコードしたもの）。
fn relative_links(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut in_code = false;
    for line in body.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        for caps in MD_LINK.captures_iter(line) {
            let raw = &caps[1];
            if raw.starts_with('#') || raw.contains("://") || raw.starts_with("mailto:") {
                continue;
            }
            let target = percent_decode(raw.split(['#', '?']).next().unwrap_or(raw));
            if !target.is_empty() {
                out.push((raw.to_string(), target));
            }
        }
    }
    out
}

/// `commit` の文書を調べる。
pub fn audit_at(cfg: &Config, commit: &str) -> Result<AuditReport> {
    let index = Index::build_at(&cfg.git, &cfg.docs_dir, commit)?;
    // リポジトリの中のファイルとフォルダ（文書の外へのリンクを確かめるため）
    let mut existing: HashSet<String> = HashSet::new();
    for e in cfg.git.ls_tree(commit, "")? {
        let mut p = e.path.as_str();
        existing.insert(p.to_string());
        while let Some((parent, _)) = p.rsplit_once('/') {
            existing.insert(parent.to_string());
            p = parent;
        }
    }
    Ok(check(cfg, &index, &existing))
}

/// 設定の ref（`HEAD` など）を調べる。
pub fn audit(cfg: &Config, git_ref: &str) -> Result<AuditReport> {
    let commit = cfg
        .git
        .resolve_commit(git_ref)
        .ok_or_else(|| Error::new(Code::NotFound, format!("ref が見つかりません: {git_ref}")))?;
    audit_at(cfg, &commit)
}

fn check(cfg: &Config, index: &Index, existing: &HashSet<String>) -> AuditReport {
    let mut findings = Vec::new();
    for s in &index.skipped {
        findings.push(Finding {
            path: s.path.clone(),
            kind: "skipped",
            message: format!("索引に入れられませんでした: {}", s.reason),
        });
    }
    let mut tag_users: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for doc in &index.docs {
        for issue in &doc.issues {
            findings.push(Finding {
                path: doc.path.clone(),
                kind: "issue",
                message: issue.clone(),
            });
        }
        for r in &doc.meta.related {
            if index.get(r).is_none() {
                findings.push(Finding {
                    path: doc.path.clone(),
                    kind: "related",
                    message: format!("related の文書が見つかりません: {r}"),
                });
            }
        }
        for t in &doc.meta.tags {
            tag_users
                .entry(t.clone())
                .or_default()
                .push(doc.path.clone());
        }
        // リンクはリポジトリのルートからのパスで確かめる（文書フォルダの外へのリンクもあるため）
        let from = cfg.repo_path(&doc.path);
        for (raw, target) in relative_links(&doc.body) {
            // `/` で始まるリンクは、GitHub と同じくリポジトリのルートから数える
            let resolved = paths::resolve_link(&from, &target);
            let ok = resolved
                .as_deref()
                .is_some_and(|p| p.is_empty() || existing.contains(p.trim_end_matches('/')));
            if !ok {
                findings.push(Finding {
                    path: doc.path.clone(),
                    kind: "link",
                    message: format!("本文のリンク先が見つかりません: {raw}"),
                });
            }
        }
    }
    for group in rules::tag_variants(tag_users.keys().map(String::as_str)) {
        let detail = group
            .iter()
            .map(|t| {
                let users = &tag_users[t];
                format!("「{t}」{}件（{}）", users.len(), users.join(", "))
            })
            .collect::<Vec<_>>()
            .join(" ／ ");
        findings.push(Finding {
            path: String::new(),
            kind: "tag_variant",
            message: format!("タグの表記ゆれ: {detail}"),
        });
    }
    AuditReport {
        commit: index.commit.clone(),
        doc_count: index.docs.len(),
        findings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Overrides;
    use crate::git::testutil::TestRepo;

    #[test]
    fn extracts_relative_links() {
        let links = relative_links(
            "[b](b.md) [web](https://x.y/z.md) [in](#h) [日本](%E6%97%A5%E6%9C%AC.md#x) ![図](img/a.png)\n```\n[c](c.md)\n```",
        );
        let targets: Vec<&str> = links.iter().map(|l| l.1.as_str()).collect();
        assert_eq!(targets, vec!["b.md", "日本.md", "img/a.png"]);
    }

    #[test]
    fn finds_problems() {
        let repo = TestRepo::new();
        let doc = |title: &str, tags: &str, extra: &str| {
            format!("---\ntitle: {title}\ntags: [{tags}]\nsummary: s\n{extra}---\n")
        };
        repo.commit_files(
            &[
                (
                    "documents/a.md",
                    &(doc("A", "react-native", "related: [gone.md]\n")
                        + "[b](b.md) [x](missing.md) [図](wire.png) [code](../src/main.rs) [root](/README.md) [dir](sub/)\n"),
                ),
                ("documents/b.md", &doc("B", "reactnative", "")),
                ("documents/sub/c.md", &doc("C", "x", "")),
                ("documents/broken.md", "---\ntitle: [壊れ\n---\n"),
                ("documents/plain.md", "本文だけ"),
                ("src/main.rs", "fn main() {}"),
            ],
            "docs",
        );
        let cfg = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap();
        let report = audit(&cfg, "HEAD").unwrap();
        assert!(!report.ok());
        let count = |k: &str| report.findings.iter().filter(|f| f.kind == k).count();
        assert_eq!(count("related"), 1);
        assert_eq!(count("link"), 2, "{:#?}", report.findings);
        assert_eq!(count("tag_variant"), 1);
        assert_eq!(count("skipped"), 1);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.path == "plain.md" && f.kind == "issue")
        );
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.kind == "link" && f.message.contains("wire.png"))
        );
    }

    #[test]
    fn clean_repo_passes() {
        let repo = TestRepo::new();
        repo.commit_files(
            &[(
                "documents/a.md",
                "---\ntitle: A\ntags: [x]\nsummary: s\n---\n[readme](../README.md)\n",
            )],
            "docs",
        );
        let cfg = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap();
        let report = audit(&cfg, "HEAD").unwrap();
        assert!(report.ok(), "{:#?}", report.findings);
        assert_eq!(report.doc_count, 1);
    }
}
