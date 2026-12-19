//! ローカルの公開ブランチを origin に追いつかせる（`sync`。OPEN_DECISIONS #13）。
//!
//! - 進めるのはローカルの公開ブランチだけで、ff-only に限る。作業ブランチへの取り込み（merge / rebase）はしない。
//!   開発者がふだんの git の操作で行う。
//! - 公開ブランチをチェックアウトしていなければ `git fetch origin <公開>:<公開>` で、作業ツリーに触らずに進める。
//! - チェックアウトしていれば、未コミットの変更が無いことを確かめてから `git merge --ff-only`。
//! - 進められない（ローカルの公開ブランチに origin に無いコミットがある・未コミットの変更がある・
//!   別の worktree でチェックアウトしている）ときは止めて、手順だけを返す。自動で reset / stash はしない。
//! - 索引は公開ブランチの先頭が変わったことで、次の呼び出しのときに作り直される。

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::app::DocsPlus;
use crate::config::REMOTE;
use crate::error::{Code, Error, Result};
use crate::frontmatter;
use crate::index::is_document_path;

/// origin の公開ブランチとローカルの公開ブランチの差（status の `origin_ahead`。OPEN_DECISIONS #21）。
///
/// 直近の fetch の時点の値。記録はしない。
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct OriginAhead {
    /// origin の公開ブランチにあって、ローカルに無いコミットの数
    pub commits: usize,
    /// そのうち文書フォルダを変えたコミットの数（文書フォルダがリポジトリ直下のときは、`.docs-plus/` だけを変えたものを除く）
    pub doc_commits: usize,
    /// ローカルの公開ブランチにあって、origin に無いコミットの数（1以上なら sync は止まる）
    pub local_only_commits: usize,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct ReviewDocument {
    pub path: String,
    pub title: String,
    /// この文書と関連する、origin 側で変わった文書のパス。
    pub changed_paths: Vec<String>,
}

struct IncomingDocChanges {
    origin_commit: String,
    paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncResult {
    /// synced（進めた）/ up_to_date（既に同じ）/ dry_run（進められる。まだ進めていない）
    pub status: &'static str,
    /// 進める前のローカルの公開ブランチ（無ければ null。sync で作る）
    pub from: Option<String>,
    /// origin の公開ブランチ（進めた先）
    pub to: String,
    /// fetch（チェックアウトしていない）/ merge_ff_only（チェックアウトしている）
    pub method: &'static str,
    #[serde(flatten)]
    pub ahead: OriginAhead,
}

impl DocsPlus {
    /// origin を確認し、結果を鮮度情報として記録する。
    /// 通信に失敗しても、呼び出し側は引き続き手元を読み、AsOf から理由を取得できる。
    pub fn fetch(&self) -> Result<()> {
        // 別スレッドの push がロックを持っていれば、終わるのを待ってから取る（write.rs の prepare と同じ）
        let lock = self.acquire_write_lock()?;
        // 検索の記録の push も行う。読み取りのための fetch なので、lazy fetch と同じく
        // push は別スレッドで行い、ここでは待たない
        let now = crate::state::now_ms();
        let (fetch_error, _) = self.fetch_origin_with(&lock, now, false)?;
        self.push_analytics_in_background(lock, fetch_error.is_none(), now);
        Ok(())
    }

    fn incoming_public_changes(&self, local: &str) -> Result<Option<IncomingDocChanges>> {
        let git = &self.cfg.git;
        let Some(origin_commit) = git.resolve_commit(&self.cfg.origin_public_ref()) else {
            return Ok(None);
        };
        let paths = git
            .changed_paths_since_merge_base(local, &origin_commit, &self.cfg.docs_dir)?
            .iter()
            .filter_map(|path| self.cfg.doc_id(path))
            .filter(|path| is_document_path(path))
            .map(str::to_owned)
            .collect();
        Ok(Some(IncomingDocChanges {
            origin_commit,
            paths,
        }))
    }

    /// origin の公開ブランチ側で変わった、文書フォルダからの相対パス。
    pub fn changed_doc_paths(&self) -> Result<Vec<String>> {
        let Some((_, local)) = self.cfg.read_ref() else {
            return Ok(Vec::new());
        };
        Ok(self
            .incoming_public_changes(&local)?
            .map(|changes| changes.paths)
            .unwrap_or_default())
    }

    /// 受け取る変更とつながる、手元で読める文書を返す。
    pub fn documents_to_review(&self) -> Result<Vec<ReviewDocument>> {
        let index = self.index()?;
        let Some(local) = &index.commit else {
            return Ok(Vec::new());
        };
        let Some(changes) = self.incoming_public_changes(local)? else {
            return Ok(Vec::new());
        };
        let changed: BTreeSet<_> = changes.paths.into_iter().collect();
        let mut candidates = BTreeMap::new();
        for path in &changed {
            // 追加・削除された関連も確認できるよう、手元と origin の両方をたどる。
            let local_related = index
                .get(path)
                .into_iter()
                .flat_map(|doc| &doc.meta.related);
            let origin_related = self
                .cfg
                .git
                .read_file(&changes.origin_commit, &self.cfg.repo_path(path))
                .map(|bytes| {
                    frontmatter::parse(&String::from_utf8_lossy(&bytes), path)
                        .meta
                        .related
                })
                .unwrap_or_default();
            let related_paths: BTreeSet<_> = local_related
                .chain(origin_related.iter())
                .chain(index.backlinks(path).into_iter().map(|doc| &doc.path))
                .filter(|related| !changed.contains(*related))
                .collect();
            for related in related_paths {
                if let Some(doc) = index.get(related) {
                    let review = candidates
                        .entry(&doc.path)
                        .or_insert_with(|| ReviewDocument {
                            path: doc.path.clone(),
                            title: doc.meta.title.clone(),
                            changed_paths: Vec::new(),
                        });
                    review.changed_paths.push(path.clone());
                }
            }
        }
        Ok(candidates.into_values().collect())
    }

    fn count(&self, range: &str, paths: &[&str]) -> Result<usize> {
        let mut args = vec!["rev-list", "--count", range];
        if !paths.is_empty() {
            args.push("--");
            args.extend(paths);
        }
        Ok(self.cfg.git.text(&args)?.parse().unwrap_or(0))
    }

    /// origin の公開ブランチがローカルより何コミット先にあるか。どちらかが無ければ None。
    pub fn origin_ahead(&self) -> Result<Option<OriginAhead>> {
        let git = &self.cfg.git;
        let (Some(local), Some(origin)) = (
            git.resolve_commit(&self.cfg.local_public_ref()),
            git.resolve_commit(&self.cfg.origin_public_ref()),
        ) else {
            return Ok(None);
        };
        if local == origin {
            return Ok(Some(OriginAhead::default()));
        }
        let ahead = format!("{local}..{origin}");
        // 文書フォルダがリポジトリ直下のときは、記録の push が `.docs-plus/` に作るコミットを文書の変更に数えない
        // （索引が隠しフォルダを文書から外すのと同じ）。そのままだと全コミットが文書の変更になり、
        // 記録の push のたびに sync を勧めてしまう
        let docs: Vec<&str> = if self.cfg.docs_dir.is_empty() {
            vec![".", ":(exclude).docs-plus"]
        } else {
            vec![self.cfg.docs_dir.as_str()]
        };
        Ok(Some(OriginAhead {
            commits: self.count(&ahead, &[])?,
            doc_commits: self.count(&ahead, &docs)?,
            local_only_commits: self.count(&format!("{origin}..{local}"), &[])?,
        }))
    }

    /// 公開ブランチをチェックアウトしている worktree（無ければ None）。
    fn public_checked_out_at(&self) -> Result<Option<String>> {
        let out = self.cfg.git.text(&["worktree", "list", "--porcelain"])?;
        let want = format!("branch {}", self.cfg.local_public_ref());
        let mut current: Option<&str> = None;
        for line in out.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                current = Some(p);
            } else if line == want {
                return Ok(current.map(str::to_string));
            }
        }
        Ok(None)
    }

    /// ローカルの公開ブランチを origin の公開ブランチまで ff-only で進める。`dry_run` なら origin の main もローカルの
    /// 公開ブランチも変えない（fetch はする。保留分の検索の行動の記録はローカルの記録に書く）。
    pub fn sync(&self, dry_run: bool) -> Result<SyncResult> {
        // 別スレッドの push がロックを持っていれば、終わるのを待ってから取る（write.rs の prepare と同じ）
        let lock = self.acquire_write_lock()?;
        let git = &self.cfg.git;
        let public = &self.cfg.public_branch;

        // dry_run は origin の main を変えない（検索の行動の記録は push しない。保留分はローカルの記録に書く）
        let (fetch_error, origin) =
            self.fetch_origin_with(&lock, crate::state::now_ms(), !dry_run)?;
        if let Some(e) = fetch_error {
            return Err(Error::new(
                Code::Git,
                format!("fetch に失敗したため、取り込めません。理由: {e}"),
            ));
        }
        let Some(origin) = origin else {
            return Err(Error::new(
                Code::NotFound,
                format!("origin に公開ブランチ {public} がありません"),
            ));
        };
        let local = git.resolve_commit(&self.cfg.local_public_ref());
        let ahead = self.origin_ahead()?.unwrap_or_default();
        let checked_out = self.public_checked_out_at()?;
        let here = git.root().to_string_lossy().into_owned();
        let method = if checked_out.is_some() {
            "merge_ff_only"
        } else {
            "fetch"
        };
        let result = |status| SyncResult {
            status,
            from: local.clone(),
            to: origin.clone(),
            method,
            ahead: ahead.clone(),
        };

        if local.as_deref() == Some(origin.as_str()) {
            return Ok(result("up_to_date"));
        }
        if ahead.local_only_commits > 0 {
            return Err(Error::new(
                Code::Conflict,
                format!(
                    "ローカルの {public} に、origin に無いコミットが {} 件あるため、ff-only で進められません。自動では直しません。\n\
                     手順: git log {REMOTE}/{public}..{public} で中身を確かめる → 要るものは別のブランチに移して PR にする → \
                     {public} を {REMOTE}/{public} にそろえる（利用者が判断して行う）",
                    ahead.local_only_commits
                ),
            ));
        }
        if let Some(wt) = &checked_out {
            if *wt != here {
                return Err(Error::new(
                    Code::Conflict,
                    format!(
                        "{public} は別の worktree（{wt}）でチェックアウトされています。手順: その worktree で git merge --ff-only {REMOTE}/{public}"
                    ),
                ));
            }
            let dirty = git.text(&["status", "--porcelain", "--untracked-files=no"])?;
            if !dirty.is_empty() {
                let files: Vec<&str> = dirty.lines().take(10).collect();
                return Err(Error::new(
                    Code::Conflict,
                    format!(
                        "{public} に未コミットの変更があるため、取り込みません（自動で stash / reset はしません）。\n\
                         手順: 変更を commit するか退避してから、もう一度 sync してください。\n{}",
                        files.join("\n")
                    ),
                ));
            }
        }
        if dry_run {
            return Ok(result("dry_run"));
        }
        match &checked_out {
            Some(_) => {
                git.run(&["merge", "--ff-only", "--quiet", &format!("{REMOTE}/{public}")])
                    .map_err(|e| {
                        Error::new(
                            Code::Git,
                            format!(
                                "git merge --ff-only に失敗しました。自動では直しません。手順: git status で状態を確かめてから git merge --ff-only {REMOTE}/{public}。{}",
                                e.message
                            ),
                        )
                    })?;
            }
            None => {
                let spec = format!("refs/heads/{public}:refs/heads/{public}");
                git.run(&["fetch", "--quiet", REMOTE, &spec]).map_err(|e| {
                    Error::new(
                        Code::Git,
                        format!(
                            "git fetch {REMOTE} {public}:{public} に失敗しました（ff-only で進められない可能性があります）。{}",
                            e.message
                        ),
                    )
                })?;
            }
        }
        Ok(result("synced"))
    }
}

#[cfg(test)]
mod tests {
    use crate::app::DocsPlus;
    use crate::config::{Config, Overrides};
    use crate::error::Code;
    use crate::git::testutil::{TestRepo, git};
    use crate::state;

    fn open(repo: &TestRepo) -> DocsPlus {
        let cfg = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap();
        DocsPlus::with_db(cfg, state::open_in_memory().unwrap()).unwrap()
    }

    /// origin の main を、clone とは別の clone から進める。
    fn push_from_elsewhere(repo: &TestRepo, files: &[(&str, &str)]) {
        let other = repo.clone.parent().unwrap().join("other");
        if !other.exists() {
            git(
                repo.clone.parent().unwrap(),
                &["clone", "-q", repo.origin.to_str().unwrap(), "other"],
            );
            git(&other, &["config", "user.name", "Other"]);
            git(&other, &["config", "user.email", "other@example.com"]);
        }
        git(&other, &["pull", "-q", "--ff-only"]);
        for (p, c) in files {
            let path = other.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, c).unwrap();
        }
        git(&other, &["add", "-A"]);
        git(&other, &["commit", "-q", "-m", "elsewhere"]);
        git(&other, &["push", "-q", "origin", "main"]);
    }

    #[test]
    fn fetch_records_success_and_failure_without_changing_local_documents() {
        let repo = TestRepo::new();
        repo.commit_files(&[("documents/a.md", "---\ntitle: A\n---\n")], "a");
        push_from_elsewhere(&repo, &[("documents/b.md", "---\ntitle: B\n---\n")]);
        push_from_elsewhere(&repo, &[("src.rs", "x")]);
        let app = open(&repo);

        app.fetch().unwrap();
        let (status, as_of) = app.status().unwrap();
        assert_eq!(status.docs.total, 1);
        assert_eq!(status.origin_ahead.unwrap().commits, 2);
        assert_eq!(as_of.fetch_status, "ok");
        assert!(as_of.fetched_at.is_some());

        git(
            &repo.clone,
            &["remote", "set-url", "origin", "../missing.git"],
        );
        app.fetch().unwrap();
        let (status, offline) = app.status().unwrap();
        assert_eq!(status.docs.total, 1);
        assert_eq!(offline.commit, as_of.commit);
        assert_eq!(offline.fetch_status, "failed");
        assert!(offline.fetch_error.unwrap().contains("missing.git"));
    }

    #[test]
    fn review_lists_related_and_backlinks_for_origin_changes_only() {
        let repo = TestRepo::new();
        repo.commit_files(
            &[
                (
                    "documents/a.md",
                    "---\ntitle: A\nrelated: [removed-related.md]\n---\n",
                ),
                (
                    "documents/removed-related.md",
                    "---\ntitle: Removed relation\n---\n",
                ),
                ("documents/参照.md", "---\ntitle: B\nrelated: [a.md]\n---\n"),
                ("documents/c.md", "---\ntitle: C\n---\n"),
                ("documents/d.md", "---\ntitle: D\n---\n"),
            ],
            "documents",
        );
        let app = open(&repo);
        assert!(app.documents_to_review().unwrap().is_empty());

        push_from_elsewhere(
            &repo,
            &[
                (
                    "documents/a.md",
                    "---\ntitle: A\nrelated: [参照.md, c.md, 追加.md]\n---\nchanged",
                ),
                (
                    "documents/追加.md",
                    "---\ntitle: E\nrelated: [参照.md]\n---\n",
                ),
                ("documents/notes.txt", "not a document"),
                ("elsewhere.md", "# outside the docs folder"),
            ],
        );
        std::fs::write(repo.clone.join("documents/d.md"), "# local change\n").unwrap();
        git(&repo.clone, &["commit", "-qam", "local"]);
        app.fetch().unwrap();

        assert_eq!(app.changed_doc_paths().unwrap(), ["a.md", "追加.md"]);
        let reviewed = app.documents_to_review().unwrap();
        assert_eq!(reviewed.len(), 3);
        assert_eq!(reviewed[0].path, "c.md");
        assert_eq!(reviewed[0].changed_paths, ["a.md"]);
        assert_eq!(reviewed[1].path, "removed-related.md");
        assert_eq!(reviewed[1].changed_paths, ["a.md"]);
        assert_eq!(reviewed[2].path, "参照.md");
        assert_eq!(reviewed[2].changed_paths, ["a.md", "追加.md"]);
    }

    #[test]
    fn sync_fast_forwards_without_touching_the_work_branch() {
        let repo = TestRepo::new();
        repo.commit_files(&[("documents/a.md", "---\ntitle: A\n---\n")], "a");
        // 開発者は作業ブランチにいて、未コミットの変更も持っている
        git(&repo.clone, &["switch", "-q", "-c", "feat/x"]);
        std::fs::write(repo.clone.join("README.md"), "wip\n").unwrap();
        push_from_elsewhere(
            &repo,
            &[("documents/b.md", "---\ntitle: B\n---\n"), ("src.rs", "x")],
        );
        push_from_elsewhere(&repo, &[("src2.rs", "y")]);

        let dp = open(&repo);
        git(&repo.clone, &["fetch", "-q", "origin"]);
        let ahead = dp.origin_ahead().unwrap().unwrap();
        assert_eq!(ahead.commits, 2);
        assert_eq!(ahead.doc_commits, 1);
        assert_eq!(ahead.local_only_commits, 0);
        let (status, _) = dp.status().unwrap();
        assert_eq!(status.origin_ahead.unwrap().commits, 2);
        // 読むのはローカルの公開ブランチ
        assert!(dp.index().unwrap().get("b.md").is_none());

        let r = dp.sync(true).unwrap();
        assert_eq!(r.status, "dry_run");
        assert_eq!(r.method, "fetch");
        assert!(dp.index().unwrap().get("b.md").is_none());

        let r = dp.sync(false).unwrap();
        assert_eq!(r.status, "synced");
        assert!(dp.index().unwrap().get("b.md").is_some());
        assert_eq!(dp.origin_ahead().unwrap().unwrap().commits, 0);
        // 作業ブランチと作業ツリーはそのまま
        let head = git(&repo.clone, &["symbolic-ref", "--short", "HEAD"]);
        assert_eq!(head.trim(), "feat/x");
        assert_eq!(
            std::fs::read_to_string(repo.clone.join("README.md")).unwrap(),
            "wip\n"
        );
        assert_eq!(dp.sync(false).unwrap().status, "up_to_date");
    }

    #[test]
    fn origin_ahead_with_root_docs_dir_does_not_count_analytics_commits_as_document_changes() {
        let repo = TestRepo::new();
        let cfg = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: Some(String::new()),
        })
        .unwrap();
        assert_eq!(cfg.docs_dir, "");
        let dp = DocsPlus::with_db(cfg, state::open_in_memory().unwrap()).unwrap();
        push_from_elsewhere(
            &repo,
            &[(".docs-plus/analytics/alice.json", "{\"schema\":1}\n")],
        );
        push_from_elsewhere(
            &repo,
            &[(".docs-plus/analytics/bob.json", "{\"schema\":1}\n")],
        );
        git(&repo.clone, &["fetch", "-q", "origin"]);
        let ahead = dp.origin_ahead().unwrap().unwrap();
        assert_eq!((ahead.commits, ahead.doc_commits), (2, 0));

        push_from_elsewhere(&repo, &[("b.md", "---\ntitle: B\n---\n")]);
        git(&repo.clone, &["fetch", "-q", "origin"]);
        let ahead = dp.origin_ahead().unwrap().unwrap();
        assert_eq!((ahead.commits, ahead.doc_commits), (3, 1));
    }

    #[test]
    fn sync_on_checked_out_public_branch_requires_clean_tree() {
        let repo = TestRepo::new();
        push_from_elsewhere(&repo, &[("documents/b.md", "---\ntitle: B\n---\n")]);
        let dp = open(&repo);

        std::fs::write(repo.clone.join("README.md"), "wip\n").unwrap();
        let e = dp.sync(false).unwrap_err();
        assert_eq!(e.code, Code::Conflict);
        assert!(e.message.contains("未コミット"));

        git(&repo.clone, &["checkout", "-q", "--", "README.md"]);
        let r = dp.sync(false).unwrap();
        assert_eq!(r.method, "merge_ff_only");
        assert_eq!(r.status, "synced");
        assert!(repo.clone.join("documents/b.md").exists());
    }

    #[test]
    fn sync_stops_when_local_public_has_own_commits() {
        let repo = TestRepo::new();
        push_from_elsewhere(&repo, &[("documents/b.md", "---\ntitle: B\n---\n")]);
        std::fs::write(repo.clone.join("local.txt"), "x").unwrap();
        git(&repo.clone, &["add", "-A"]);
        git(&repo.clone, &["commit", "-q", "-m", "local"]);
        let dp = open(&repo);
        let e = dp.sync(false).unwrap_err();
        assert_eq!(e.code, Code::Conflict);
        assert!(e.message.contains("ff-only"));
    }
}
