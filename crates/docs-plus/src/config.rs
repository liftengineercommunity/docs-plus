//! 設定（DECISIONS 4章）。
//!
//! | 設定 | 置き場所 |
//! |---|---|
//! | 文書フォルダ・公開ブランチ・取り込みの方式 | リポジトリにコミットする `.docs-plus/config.toml`（チームで共通） |
//! | 利用者名・検索の行動の記録を取らない設定 | `git config docs-plus.*`（人ごと） |
//! | その場だけの上書き | `--repo` / `--docs-dir` |
//!
//! ```toml
//! # .docs-plus/config.toml
//! [docs]
//! dirs = ["documents"]     # 今は先頭の1つだけを使う。将来は複数のフォルダを読む
//! public_branch = "main"   # 省略すると origin/HEAD が指すブランチ
//!
//! [sync]
//! strategy = "merge"       # 作業ブランチへの取り込みの方式（merge / rebase）。DECISIONS 3章（未決）
//! ```

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::git::Git;

/// リポジトリの中の設定ファイルの場所。
pub const CONFIG_FILE: &str = ".docs-plus/config.toml";
/// 文書フォルダを指定しないときに探す名前（この順）。DECISIONS 1章
pub const DEFAULT_DOCS_DIRS: [&str; 2] = ["documents", "Documents"];
/// docs+ が使う remote。
pub const REMOTE: &str = "origin";

/// コマンドラインからの上書き。
#[derive(Debug, Clone, Default)]
pub struct Overrides {
    /// リポジトリ（省略するとカレントディレクトリを含むリポジトリ）
    pub repo: Option<PathBuf>,
    /// 文書フォルダ（リポジトリのルートからの相対パス）
    pub docs_dir: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncStrategy {
    #[default]
    Merge,
    Rebase,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    #[serde(default)]
    docs: DocsSection,
    #[serde(default)]
    sync: SyncSection,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DocsSection {
    dirs: Option<Vec<String>>,
    public_branch: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SyncSection {
    strategy: Option<SyncStrategy>,
}

/// 読み込んだ設定。
#[derive(Debug, Clone)]
pub struct Config {
    pub git: Git,
    /// 使う文書フォルダ（リポジトリのルートからの相対パス。末尾の `/` なし。空ならリポジトリ全体）
    pub docs_dir: String,
    /// 設定された文書フォルダの全部（将来、複数のフォルダを読むため）
    pub docs_dirs: Vec<String>,
    /// 文書フォルダをどう決めたか（config / option / auto / default）
    pub docs_dir_source: &'static str,
    pub public_branch: String,
    /// ブランチの名前空間に使う利用者名
    pub user: String,
    pub sync_strategy: SyncStrategy,
    /// 検索の行動を記録するか（`git config docs-plus.analytics false` で止める）
    pub analytics: bool,
    /// 読み込んだ設定ファイル（無ければ None）
    pub config_file: Option<PathBuf>,
}

fn clean_dir(dir: &str) -> Result<String> {
    let d = dir.trim().trim_matches('/').to_string();
    if d.split('/').any(|seg| seg == ".." || seg == ".")
        || Path::new(&d).is_absolute()
        || d.contains('\\')
    {
        return Err(Error::invalid(format!(
            "文書フォルダはリポジトリのルートからの相対パスにしてください: {dir}"
        )));
    }
    Ok(d)
}

fn read_file_config(path: &Path) -> Result<Option<FileConfig>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    toml::from_str(&text)
        .map(Some)
        .map_err(|e| Error::invalid(format!("{} を読めません: {e}", path.display())))
}

impl Config {
    pub fn load(o: &Overrides) -> Result<Self> {
        let start = match &o.repo {
            Some(p) => p.clone(),
            None => std::env::current_dir()?,
        };
        let git = Git::discover(&start)?;
        let file_path = git.root().join(CONFIG_FILE);
        let file = read_file_config(&file_path)?;
        let config_file = file.as_ref().map(|_| file_path);
        let file = file.unwrap_or_default();

        let public_branch = file
            .docs
            .public_branch
            .filter(|b| !b.trim().is_empty())
            .or_else(|| git.config("docs-plus.branch"))
            .or_else(|| {
                git.text(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
                    .ok()
                    .and_then(|s| s.strip_prefix("origin/").map(str::to_string))
            })
            .unwrap_or_else(|| "main".to_string());

        let configured: Vec<String> = file
            .docs
            .dirs
            .unwrap_or_default()
            .iter()
            .map(|d| clean_dir(d))
            .collect::<Result<_>>()?;

        let mut cfg = Self {
            docs_dir: String::new(),
            docs_dirs: configured.clone(),
            docs_dir_source: "default",
            public_branch,
            user: git
                .config("docs-plus.user")
                .or_else(|| git.config("user.name"))
                .unwrap_or_else(|| "unknown".to_string()),
            sync_strategy: file.sync.strategy.unwrap_or_default(),
            analytics: git
                .config("docs-plus.analytics")
                .is_none_or(|v| !matches!(v.as_str(), "false" | "0" | "no" | "off")),
            config_file,
            git,
        };

        (cfg.docs_dir, cfg.docs_dir_source) = match (&o.docs_dir, configured.first()) {
            (Some(d), _) => (clean_dir(d)?, "option"),
            (None, Some(d)) => (d.clone(), "config"),
            (None, None) => match cfg.detect_docs_dir() {
                Some(d) => (d, "auto"),
                None => (DEFAULT_DOCS_DIRS[0].to_string(), "default"),
            },
        };
        if cfg.docs_dirs.is_empty() {
            cfg.docs_dirs.push(cfg.docs_dir.clone());
        }
        Ok(cfg)
    }

    /// 公開ブランチの直下（無ければ作業ツリー）から `documents/` か `Documents/` を探す。
    fn detect_docs_dir(&self) -> Option<String> {
        let names: Vec<String> = match self.read_ref() {
            Some((_, oid)) => self.git.top_level_names(&oid).ok()?,
            None => std::fs::read_dir(self.git.root())
                .ok()?
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .collect(),
        };
        DEFAULT_DOCS_DIRS
            .iter()
            .find(|d| names.iter().any(|n| n == *d))
            .map(|d| d.to_string())
    }

    /// 読むときの基準のコミット: `origin/<公開ブランチ>`、無ければローカルの公開ブランチ（DECISIONS 2章）。
    /// 返り値は（ref の名前, コミットの OID）。どちらも無ければ None。
    pub fn read_ref(&self) -> Option<(String, String)> {
        let remote = format!("refs/remotes/{REMOTE}/{}", self.public_branch);
        let local = format!("refs/heads/{}", self.public_branch);
        [remote, local]
            .into_iter()
            .find_map(|r| self.git.resolve_commit(&r).map(|oid| (r, oid)))
    }

    /// 文書 ID（文書フォルダからの相対パス）をリポジトリのルートからのパスにする。
    pub fn repo_path(&self, doc: &str) -> String {
        if self.docs_dir.is_empty() {
            doc.to_string()
        } else {
            format!("{}/{doc}", self.docs_dir)
        }
    }

    /// リポジトリのルートからのパスを文書 ID にする。文書フォルダの外なら None。
    pub fn doc_id<'a>(&self, repo_path: &'a str) -> Option<&'a str> {
        if self.docs_dir.is_empty() {
            return Some(repo_path);
        }
        repo_path
            .strip_prefix(self.docs_dir.as_str())
            .and_then(|r| r.strip_prefix('/'))
    }

    /// 状態 DB などを置くフォルダ（`.git/docs-plus`）。clone ごとに持ち、リポジトリには入らない。
    pub fn state_dir(&self) -> Result<PathBuf> {
        Ok(self.git.common_dir()?.join("docs-plus"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testutil::{TestRepo, git};

    fn load(repo: &TestRepo, docs_dir: Option<&str>) -> Config {
        Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: docs_dir.map(str::to_string),
        })
        .unwrap()
    }

    #[test]
    fn detects_docs_dir_and_branch() {
        let repo = TestRepo::new();
        repo.commit_files(&[("Documents/a.md", "a")], "docs");
        let cfg = load(&repo, None);
        assert_eq!(cfg.docs_dir, "Documents");
        assert_eq!(cfg.docs_dir_source, "auto");
        assert_eq!(cfg.public_branch, "main");
        assert_eq!(cfg.user, "Test User");
        assert!(cfg.analytics);
        assert_eq!(cfg.read_ref().unwrap().0, "refs/remotes/origin/main");
        assert_eq!(cfg.repo_path("ops/a.md"), "Documents/ops/a.md");
        assert_eq!(cfg.doc_id("Documents/ops/a.md"), Some("ops/a.md"));
        assert_eq!(cfg.doc_id("src/a.md"), None);
        assert!(cfg.state_dir().unwrap().ends_with(".git/docs-plus"));
    }

    #[test]
    fn config_file_git_config_and_overrides() {
        let repo = TestRepo::new();
        repo.commit_files(
            &[(
                CONFIG_FILE,
                "[docs]\ndirs = [\"knowledge/\"]\npublic_branch = \"main\"\n[sync]\nstrategy = \"rebase\"\n",
            )],
            "config",
        );
        git(&repo.clone, &["config", "docs-plus.user", "moto060314"]);
        git(&repo.clone, &["config", "docs-plus.analytics", "false"]);
        let cfg = load(&repo, None);
        assert_eq!(cfg.docs_dir, "knowledge");
        assert_eq!(cfg.docs_dir_source, "config");
        assert_eq!(cfg.sync_strategy, SyncStrategy::Rebase);
        assert_eq!(cfg.user, "moto060314");
        assert!(!cfg.analytics);
        assert!(cfg.config_file.is_some());

        let cfg = load(&repo, Some("other"));
        assert_eq!(cfg.docs_dir, "other");
        assert_eq!(cfg.docs_dir_source, "option");
    }

    #[test]
    fn rejects_bad_config() {
        let repo = TestRepo::new();
        repo.commit_files(&[(CONFIG_FILE, "[docs]\ndirz = []\n")], "bad");
        assert!(
            Config::load(&Overrides {
                repo: Some(repo.clone.clone()),
                docs_dir: None
            })
            .is_err()
        );
        let repo = TestRepo::new();
        assert!(
            Config::load(&Overrides {
                repo: Some(repo.clone.clone()),
                docs_dir: Some("../x".into())
            })
            .is_err()
        );
    }
}
