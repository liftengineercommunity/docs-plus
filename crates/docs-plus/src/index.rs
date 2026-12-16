//! 索引（SPEC 5.2）。docs- はフォルダを走査して SQLite に入れていたが、docs+ は
//! 公開ブランチのコミットから git オブジェクトを読んでメモリに持つ。
//!
//! - 作業ツリーの未コミットの編集や、書き込み中の状態に左右されない。
//! - `.docsplusignore`（文書フォルダの直下、gitignore と同じ書き方）に当たる文書は読まない（OPEN_DECISIONS #15）。
//! - frontmatter が読めない文書は索引から外して警告する（SPEC 5.8）。frontmatter が無い・項目が
//!   足りない文書は、補ったうえで索引に入れ、`issues` に記録する（audit で直す）。

use std::collections::HashMap;

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::Serialize;

use crate::config::Config;
use crate::error::Result;
use crate::frontmatter::{self, Meta};
use crate::git::Git;
use crate::{paths, text};

/// 読ませない文書を書くファイル（文書フォルダの直下）。
pub const IGNORE_FILE: &str = ".docsplusignore";

/// 索引の1文書。
#[derive(Debug, Clone)]
pub struct Doc {
    /// 文書 ID（文書フォルダからの相対パス）
    pub path: String,
    /// 内容の blob OID。`get` の `if_not_changed_since` と `update` の `base` に使う
    pub blob: String,
    pub meta: Meta,
    /// frontmatter を除いた本文
    pub body: String,
    /// 内容の大きさ（バイト）
    pub size: usize,
    /// 最終コミット日時（UNIX 秒）
    pub updated_at: Option<i64>,
    pub issues: Vec<String>,
    /// 検索用に正規化したもの（NFKC・小文字）
    pub(crate) folded: Folded,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Folded {
    pub title: String,
    pub tags: String,
    pub summary: String,
    pub body: String,
}

/// 概要層（SPEC 4章の原則1）。一覧・検索結果・似ている文書で共通に使う。
#[derive(Debug, Clone, Serialize)]
pub struct DocSummary {
    pub path: String,
    pub title: String,
    pub tags: Vec<String>,
    pub summary: String,
    /// 最終コミット日時（UNIX 秒）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<i64>,
    /// `status: archived` の文書か（archived のときだけ出す）
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    /// frontmatter などに問題があるか（あるときだけ出す。中身は audit で見る）
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_issues: bool,
}

impl Doc {
    pub fn summary(&self) -> DocSummary {
        DocSummary {
            path: self.path.clone(),
            title: self.meta.title.clone(),
            tags: self.meta.tags.clone(),
            summary: self.meta.summary.clone(),
            updated_at: self.updated_at,
            archived: self.meta.archived(),
            has_issues: !self.issues.is_empty(),
        }
    }
}

/// 索引に入れなかった文書。
#[derive(Debug, Clone, Serialize)]
pub struct Skipped {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default)]
pub struct Index {
    /// 索引を作った ref と、そのコミット（公開ブランチが無ければ None）
    pub ref_name: Option<String>,
    pub commit: Option<String>,
    pub docs: Vec<Doc>,
    by_path: HashMap<String, usize>,
    /// `.docsplusignore` で外した文書の数
    pub ignored: usize,
    /// frontmatter が読めないなどで外した文書
    pub skipped: Vec<Skipped>,
}

/// 文書フォルダ内の Markdown を対象にし、隠しファイルと隠しフォルダを外す。
pub(crate) fn is_document_path(path: &str) -> bool {
    path.to_lowercase().ends_with(".md") && !path.split('/').any(|part| part.starts_with('.'))
}

fn build_ignore(content: Option<&[u8]>) -> Gitignore {
    let mut b = GitignoreBuilder::new("");
    if let Some(c) = content {
        for line in String::from_utf8_lossy(c).lines() {
            // 書き間違いの行は無視する（全体は止めない）
            let _ = b.add_line(None, line);
        }
    }
    b.build().unwrap_or_else(|_| Gitignore::empty())
}

impl Index {
    /// 設定の公開ブランチから作る。公開ブランチが無ければ空の索引。
    pub fn build(cfg: &Config) -> Result<Self> {
        match cfg.read_ref() {
            Some((ref_name, oid)) => {
                let mut idx = Self::build_at(&cfg.git, &cfg.docs_dir, &oid)?;
                idx.ref_name = Some(ref_name);
                Ok(idx)
            }
            None => Ok(Self::default()),
        }
    }

    /// コミット `commit` の `docs_dir` 以下から作る。
    pub fn build_at(git: &Git, docs_dir: &str, commit: &str) -> Result<Self> {
        let prefix = if docs_dir.is_empty() {
            String::new()
        } else {
            format!("{docs_dir}/")
        };
        let entries = git.ls_tree(commit, docs_dir)?;
        let ignore_path = format!("{prefix}{IGNORE_FILE}");
        let ignore_oid = entries
            .iter()
            .find(|e| e.path == ignore_path)
            .map(|e| e.oid.clone());
        let ignore_blob = ignore_oid.and_then(|oid| {
            git.read_blobs(std::slice::from_ref(&oid))
                .ok()?
                .remove(&oid)
        });
        let ignore = build_ignore(ignore_blob.as_deref());

        let mut idx = Self {
            commit: Some(commit.to_string()),
            ..Default::default()
        };
        let mut targets = Vec::new();
        for e in entries {
            let Some(id) = e.path.strip_prefix(&prefix) else {
                continue;
            };
            if !e.is_file() || !is_document_path(id) {
                continue;
            }
            if ignore.matched_path_or_any_parents(id, false).is_ignore() {
                idx.ignored += 1;
                continue;
            }
            targets.push((id.to_string(), e.oid));
        }

        let oids: Vec<String> = targets.iter().map(|(_, o)| o.clone()).collect();
        let blobs = git.read_blobs(&oids)?;
        let times = git.last_commit_times(commit, docs_dir)?;
        for (id, oid) in targets {
            let Some(bytes) = blobs.get(&oid) else {
                idx.skipped.push(Skipped {
                    path: id,
                    reason: "git オブジェクトを読めません".into(),
                });
                continue;
            };
            let Ok(content) = std::str::from_utf8(bytes) else {
                idx.skipped.push(Skipped {
                    path: id,
                    reason: "UTF-8 ではありません".into(),
                });
                continue;
            };
            let stem = paths::doc_stem(&id).to_string();
            let parsed = frontmatter::parse(content, &stem);
            if let Some(e) = parsed
                .issues
                .iter()
                .find(|i| i.contains("frontmatter を読めません"))
            {
                idx.skipped.push(Skipped {
                    path: id,
                    reason: e.clone(),
                });
                continue;
            }
            let folded = Folded {
                title: text::fold(&parsed.meta.title),
                tags: parsed.meta.tags.join(" "),
                summary: text::fold(&parsed.meta.summary),
                body: text::fold(&parsed.body),
            };
            idx.by_path.insert(id.clone(), idx.docs.len());
            idx.docs.push(Doc {
                updated_at: times.get(&format!("{prefix}{id}")).copied(),
                path: id,
                blob: oid,
                meta: parsed.meta,
                body: parsed.body,
                size: bytes.len(),
                issues: parsed.issues,
                folded,
            });
        }
        idx.docs.sort_by(|a, b| a.path.cmp(&b.path));
        idx.by_path = idx
            .docs
            .iter()
            .enumerate()
            .map(|(i, d)| (d.path.clone(), i))
            .collect();
        Ok(idx)
    }

    pub fn get(&self, path: &str) -> Option<&Doc> {
        self.by_path.get(path).map(|i| &self.docs[*i])
    }

    /// `path` を related に持つ文書（逆引き）。
    pub fn backlinks(&self, path: &str) -> Vec<&Doc> {
        self.docs
            .iter()
            .filter(|d| d.meta.related.iter().any(|r| r == path))
            .collect()
    }

    /// 使われているタグ（重複なし・名前順）。
    pub fn tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = self
            .docs
            .iter()
            .flat_map(|d| d.meta.tags.iter().cloned())
            .collect();
        tags.sort();
        tags.dedup();
        tags
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Overrides;
    use crate::git::testutil::TestRepo;

    pub(crate) fn doc(title: &str, tags: &str, summary: &str, body: &str) -> String {
        format!("---\ntitle: {title}\ntags: [{tags}]\nsummary: {summary}\n---\n{body}\n")
    }

    #[test]
    fn builds_from_public_branch() {
        let repo = TestRepo::new();
        repo.commit_files(
            &[
                (
                    "documents/ops/oncall.md",
                    &doc("当番", "ops", "当番の手順", "夜間は電話"),
                ),
                (
                    "documents/spec/pay.md",
                    "---\ntitle: 決済\ntags: [API]\nsummary: 決済\nrelated: [ops/oncall.md]\n---\n本文",
                ),
                ("documents/plain.md", "# 見出しだけ\n本文"),
                ("documents/broken.md", "---\ntitle: [壊れ\n---\n"),
                ("documents/old/memo.md", &doc("古い", "x", "古い", "")),
                ("documents/.docsplusignore", "old/\n"),
                ("documents/image.png", "png"),
                ("src/readme.md", &doc("外", "x", "外", "")),
            ],
            "docs",
        );
        // 作業ツリーだけの変更は索引に載らない
        std::fs::write(repo.clone.join("documents/ops/oncall.md"), "未コミット").unwrap();

        let cfg = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap();
        let idx = Index::build(&cfg).unwrap();
        let paths: Vec<&str> = idx.docs.iter().map(|d| d.path.as_str()).collect();
        assert_eq!(paths, vec!["ops/oncall.md", "plain.md", "spec/pay.md"]);
        assert_eq!(idx.ignored, 1);
        assert_eq!(idx.skipped.len(), 1);
        assert_eq!(idx.skipped[0].path, "broken.md");

        let oncall = idx.get("ops/oncall.md").unwrap();
        assert!(oncall.body.contains("夜間は電話"));
        assert!(oncall.updated_at.is_some());
        assert_eq!(oncall.blob.len(), 40);
        assert!(idx.get("plain.md").unwrap().issues.len() >= 2);
        assert_eq!(idx.get("spec/pay.md").unwrap().meta.tags, vec!["api"]);
        assert_eq!(idx.backlinks("ops/oncall.md")[0].path, "spec/pay.md");
        assert_eq!(idx.tags(), vec!["api", "ops"]);
    }

    /// title も見出しも無い文書の代わりの名前は、Windows でも `a:b.md` を `a:b` にする
    /// （`Path` のようにドライブ名付きと読まない）。`:` を含む文書は新しくは書けないが、
    /// ほかの OS で書かれて main に残りうる（#75）
    #[test]
    fn stem_of_drive_like_name_is_the_same_on_every_os() {
        let repo = TestRepo::new();
        let commit = crate::git::testutil::commit_docs_without_worktree(
            &repo.clone,
            &[("a:b.md", "本文だけ\n"), ("C:x.v2.md", "本文だけ\n")],
        );
        let git = crate::git::Git::discover(&repo.clone).unwrap();
        let idx = Index::build_at(&git, "documents", &commit).unwrap();
        assert_eq!(idx.get("a:b.md").unwrap().meta.title, "a:b");
        assert_eq!(idx.get("C:x.v2.md").unwrap().meta.title, "C:x.v2");
    }

    #[test]
    fn empty_without_public_branch() {
        let tmp = tempfile::tempdir().unwrap();
        crate::git::testutil::git(tmp.path(), &["init", "-q", "-b", "main"]);
        let cfg = Config::load(&Overrides {
            repo: Some(tmp.path().to_path_buf()),
            docs_dir: None,
        })
        .unwrap();
        let idx = Index::build(&cfg).unwrap();
        assert!(idx.docs.is_empty());
        assert!(idx.commit.is_none());
    }
}
