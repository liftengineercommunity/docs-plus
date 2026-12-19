//! 文書の本文の取得（get）と、似ている文書（similar）。docs- の docs.rs から移植した。
//!
//! - `get` は複数パスの一括取得、`ref` 指定、`section` 指定、`if_not_changed_since`（blob OID）と
//!   `force`、合計サイズの上限に対応する（SPEC 5.3・第6章）。
//! - `similar` は既存の検索の再利用で作る（SPEC 5.6）。新しい索引は作らない。

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::error::{Code, Error, Result};
use crate::index::{Doc, DocSummary, Index};
use crate::{frontmatter, paths, search, text};

/// get で一度に返す本文の合計の上限（バイト）。OPEN_DECISIONS #6
pub const GET_MAX_BYTES: usize = 64 * 1024;
/// similar の件数（SPEC_DIFF B）
pub const SIMILAR_LIMIT: usize = 5;

#[derive(Debug, Clone, Serialize)]
pub struct DocRef {
    pub path: String,
    /// 索引に無い（リンク切れ）なら None
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocDetail {
    #[serde(flatten)]
    pub summary: DocSummary,
    /// 内容の blob OID。次の get の if_not_changed_since と、update / delete の base に使う
    pub blob: String,
    pub related: Vec<DocRef>,
    /// この文書を related に持つ文書（逆引き）
    pub backlinks: Vec<DocRef>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// frontmatter を除いた本文（section を指定したらその節だけ）
    pub body: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct GetResult {
    pub docs: Vec<DocDetail>,
    /// 合計サイズの上限を超えたため取得しなかったパス
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_fetched: Vec<String>,
    /// 存在しないパス
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// if_not_changed_since と同じだったため本文を返さなかったパス
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unchanged: Vec<String>,
    /// 呼び出し側への注意
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct GetParams {
    pub paths: Vec<String>,
    /// コミット・ブランチ・タグ。省略するとローカルの公開ブランチ（索引と同じ版）
    #[serde(rename = "ref")]
    pub git_ref: Option<String>,
    /// パス → 前に読んだときの blob。今も同じなら本文を返さない（読み直しを省く）
    pub if_not_changed_since: HashMap<String, String>,
    /// true なら if_not_changed_since を無視して本文を必ず返す
    pub force: bool,
    /// 見出しの文字列。指定するとその見出しの節だけを返す
    pub section: Option<String>,
}

fn refs(index: &Index, paths: &[String]) -> Vec<DocRef> {
    paths
        .iter()
        .map(|p| DocRef {
            path: p.clone(),
            title: index.get(p).map(|d| d.meta.title.clone()),
        })
        .collect()
}

/// `ref` の版の文書を読む（索引に無い版）。
fn doc_at(cfg: &Config, commit: &str, path: &str) -> Option<Doc> {
    let repo_path = cfg.repo_path(path);
    let oid = cfg.git.blob_oid(commit, &repo_path)?;
    let bytes = cfg
        .git
        .read_blobs(std::slice::from_ref(&oid))
        .ok()?
        .remove(&oid)?;
    let content = String::from_utf8_lossy(&bytes);
    let stem = paths::doc_stem(path);
    let parsed = frontmatter::parse(&content, stem);
    Some(Doc {
        path: path.to_string(),
        blob: oid,
        meta: parsed.meta,
        body: parsed.body,
        size: bytes.len(),
        updated_at: None,
        issues: parsed.issues,
        folded: Default::default(),
    })
}

/// 本文を取得する。
pub fn get(cfg: &Config, index: &Index, p: &GetParams) -> Result<GetResult> {
    if p.paths.is_empty() {
        return Err(Error::invalid("paths に1つ以上の文書パスを渡してください"));
    }
    let commit = match p
        .git_ref
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
    {
        Some(r) => Some(
            cfg.git
                .resolve_commit(r)
                .ok_or_else(|| Error::new(Code::NotFound, format!("ref が見つかりません: {r}")))?,
        ),
        None => None,
    };
    let mut result = GetResult::default();
    let mut total = 0usize;
    for path in &p.paths {
        paths::validate_doc_path(path)?;
        let owned;
        let doc: &Doc = match &commit {
            Some(c) => match doc_at(cfg, c, path) {
                Some(d) => {
                    owned = d;
                    &owned
                }
                None => {
                    result.missing.push(path.clone());
                    continue;
                }
            },
            None => match index.get(path) {
                Some(d) => d,
                None => {
                    result.missing.push(path.clone());
                    continue;
                }
            },
        };
        if !p.force
            && p.if_not_changed_since
                .get(path)
                .is_some_and(|b| b.trim() == doc.blob)
        {
            result.unchanged.push(path.clone());
            continue;
        }
        if total + doc.size > GET_MAX_BYTES && !result.docs.is_empty() {
            result.not_fetched.push(path.clone());
            continue;
        }
        total += doc.size;
        let body = match &p.section {
            Some(name) => match paths::extract_section(&doc.body, name) {
                Some(sec) => sec,
                None => {
                    result.notes.push(format!(
                        "{path} に見出し「{name}」が無いため、本文全体を返しました"
                    ));
                    doc.body.clone()
                }
            },
            None => doc.body.clone(),
        };
        let mut summary = doc.summary();
        if summary.updated_at.is_none() {
            summary.updated_at = index.get(path).and_then(|d| d.updated_at);
        }
        result.docs.push(DocDetail {
            summary,
            blob: doc.blob.clone(),
            related: refs(index, &doc.meta.related),
            backlinks: index
                .backlinks(path)
                .into_iter()
                .map(|d| DocRef {
                    path: d.path.clone(),
                    title: Some(d.meta.title.clone()),
                })
                .collect(),
            sources: doc.meta.sources.clone(),
            body,
            issues: doc.issues.clone(),
        });
    }
    if !result.unchanged.is_empty() {
        result.notes.push(
            "unchanged の文書は前に読んだときから変わっていないため、本文を返していません。本文を手元に持っていない場合（会話が要約された後など）は force: true で取り直してください".into(),
        );
    }
    if !result.not_fetched.is_empty() {
        result.notes.push(format!(
            "合計サイズの上限（{} KB）を超えたため、not_fetched の文書は取得していません。必要なら分けて get してください",
            GET_MAX_BYTES / 1024
        ));
    }
    Ok(result)
}

/// title・summary を記号と空白で区切った片（2文字以上）。
fn pieces(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in text::normalize(s).split(|c: char| !c.is_alphanumeric()) {
        if p.chars().count() >= 2 && !out.iter().any(|o| o == p) {
            out.push(p.to_string());
        }
    }
    out
}

/// これから書く（または書いた）文書に似ている文書（SPEC 5.6）。
///
/// ①同じタグの文書を拾う ②title と summary を記号と空白で区切った各片で検索する
/// ③ヒット数の重み付き合計で並べ、上位 `limit` 件を概要だけで返す。`exclude` のパスは除く。
pub fn similar(
    index: &Index,
    title: &str,
    tags: &[String],
    summary: &str,
    exclude: &str,
    limit: usize,
) -> Vec<DocSummary> {
    let mut queries = pieces(title);
    for p in pieces(summary) {
        if !queries.contains(&p) {
            queries.push(p);
        }
    }
    let folded: Vec<String> = queries.iter().map(|q| text::fold(q)).collect();
    let mut scored: Vec<(&Doc, f64)> = index
        .docs
        .iter()
        .filter(|d| d.path != exclude && !d.meta.archived())
        .filter_map(|d| {
            let tag_hits = tags.iter().filter(|t| d.meta.tags.contains(t)).count() as f64;
            let text_hits: f64 = folded.iter().filter_map(|q| search::term_score(d, q)).sum();
            let score = tag_hits * 4.0 + text_hits;
            (score > 0.0).then_some((d, score))
        })
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.path.cmp(&b.0.path)));
    scored
        .into_iter()
        .take(limit)
        .map(|(d, _)| d.summary())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Overrides;
    use crate::git::testutil::TestRepo;

    fn doc(title: &str, tags: &str, summary: &str, body: &str) -> String {
        format!("---\ntitle: {title}\ntags: [{tags}]\nsummary: {summary}\n---\n{body}\n")
    }

    fn setup() -> (TestRepo, Config, Index) {
        let repo = TestRepo::new();
        repo.commit_files(
            &[
                (
                    "documents/ops/oncall.md",
                    &doc(
                        "当番の手順",
                        "ops",
                        "夜間当番",
                        "# 当番\n## 連絡\n電話する\n## 引き継ぎ\n朝に書く",
                    ),
                ),
                (
                    "documents/spec/pay.md",
                    "---\ntitle: 決済エラー\ntags: [api]\nsummary: エラーコード\nrelated: [ops/oncall.md, none.md]\nsources: [https://example.com/1]\n---\n本文",
                ),
                ("documents/big.md", &doc("大きい", "x", "大", &"あ".repeat(70_000))),
            ],
            "docs",
        );
        let cfg = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap();
        let idx = Index::build(&cfg).unwrap();
        (repo, cfg, idx)
    }

    fn params(paths: &[&str]) -> GetParams {
        GetParams {
            paths: paths.iter().map(|p| p.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn gets_docs_with_links_and_limits() {
        let (_repo, cfg, idx) = setup();
        let r = get(&cfg, &idx, &params(&["spec/pay.md", "none.md"])).unwrap();
        assert_eq!(r.docs.len(), 1);
        assert_eq!(r.missing, vec!["none.md"]);
        let d = &r.docs[0];
        assert_eq!(d.related[0].title.as_deref(), Some("当番の手順"));
        assert_eq!(d.related[1].title, None);
        assert_eq!(d.sources, vec!["https://example.com/1"]);

        let r = get(&cfg, &idx, &params(&["ops/oncall.md"])).unwrap();
        assert_eq!(r.docs[0].backlinks[0].path, "spec/pay.md");

        // 合計の上限: 1件目は大きくても返し、2件目以降は not_fetched
        let r = get(&cfg, &idx, &params(&["big.md", "ops/oncall.md"])).unwrap();
        assert_eq!(r.docs.len(), 1);
        assert_eq!(r.not_fetched, vec!["ops/oncall.md"]);

        assert!(get(&cfg, &idx, &params(&["../x.md"])).is_err());
    }

    #[test]
    fn unchanged_force_section_and_ref() {
        let (repo, cfg, idx) = setup();
        let blob = idx.get("ops/oncall.md").unwrap().blob.clone();
        let mut p = params(&["ops/oncall.md"]);
        p.if_not_changed_since.insert("ops/oncall.md".into(), blob);
        let r = get(&cfg, &idx, &p).unwrap();
        assert!(r.docs.is_empty());
        assert_eq!(r.unchanged, vec!["ops/oncall.md"]);
        assert!(r.notes[0].contains("force"));
        p.force = true;
        assert_eq!(get(&cfg, &idx, &p).unwrap().docs.len(), 1);

        let mut p = params(&["ops/oncall.md"]);
        p.section = Some("連絡".into());
        assert_eq!(
            get(&cfg, &idx, &p).unwrap().docs[0].body,
            "## 連絡\n電話する"
        );

        let first = crate::git::testutil::git(&repo.clone, &["rev-parse", "HEAD~1"]);
        let mut p = params(&["ops/oncall.md"]);
        p.git_ref = Some(first);
        assert_eq!(get(&cfg, &idx, &p).unwrap().missing, vec!["ops/oncall.md"]);
        p.git_ref = Some("no-such-ref".into());
        assert!(get(&cfg, &idx, &p).is_err());
    }

    /// ref の版の文書でも、title が無いときの代わりの名前は Windows で `a:b.md` を `a:b` にする（#75）
    #[test]
    fn stem_of_drive_like_name_at_ref_is_the_same_on_every_os() {
        let (repo, cfg, idx) = setup();
        let commit = crate::git::testutil::commit_docs_without_worktree(
            &repo.clone,
            &[("a:b.md", "本文だけ\n")],
        );
        let mut p = params(&["a:b.md"]);
        p.git_ref = Some(commit);
        let r = get(&cfg, &idx, &p).unwrap();
        assert_eq!(r.docs[0].summary.title, "a:b");
    }

    #[test]
    fn finds_similar_docs() {
        let (_repo, _cfg, idx) = setup();
        let s = similar(&idx, "当番の連絡", &["ops".into()], "夜間", "", 5);
        assert_eq!(s[0].path, "ops/oncall.md");
        let s = similar(&idx, "当番の連絡", &[], "", "ops/oncall.md", 5);
        assert!(s.iter().all(|d| d.path != "ops/oncall.md"));
        assert!(similar(&idx, "無関係", &[], "", "", 5).is_empty());
    }
}
