//! `docs+ init`（SPEC 5.9）。導入の最初の一歩: `.docs-plus/config.toml` を作り、
//! `.docs-plus/config.local.toml` を `.gitignore` に足す。
//!
//! - `Config::load` に頼らない（設定ファイルが壊れていても、コミットが無くても動く）。
//!   自動判定は `Config` と同じ判定を使う（文書フォルダは `Config::detect_docs_dir`、公開ブランチは origin/HEAD → main）。
//! - すでにあるものは書き換えない（`config.toml` は作るだけ、`.gitignore` は1行足すだけ）。
//! - ネットワークに出ない（fetch・push をしない）。状態 DB（`.git/docs-plus/`）も作らない。

use std::path::{Path, PathBuf};

use crate::config::{
    self, CONFIG_FILE, Config, DEFAULT_DOCS_DIRS, LOCAL_CONFIG_FILE, Overrides, REMOTE,
};
use crate::error::{Error, Result};
use crate::git::Git;

/// `.gitignore` の場所（リポジトリのルートから）。
pub const GITIGNORE_FILE: &str = ".gitignore";
/// origin/HEAD が無いときの公開ブランチ（`Config::load` と同じ既定）。
const DEFAULT_PUBLIC_BRANCH: &str = "main";

/// 文書フォルダをどう決めたか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocsDirFrom {
    /// `--docs-dir` の値
    Arg,
    /// 公開ブランチの直下（無ければ作業ツリー）で見つけた
    Found,
    /// 見つからないので既定（`DEFAULT_DOCS_DIRS[0]` = documents）
    Default,
}

/// 公開ブランチをどう決めたか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchFrom {
    /// origin/HEAD が指すブランチ
    OriginHead,
    /// origin/HEAD が無いので既定（main）
    Default,
}

/// `config.toml` に書いた値と、その決め方。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detected {
    pub docs_dir: String,
    pub docs_dir_from: DocsDirFrom,
    pub public_branch: String,
    pub branch_from: BranchFrom,
}

/// `.docs-plus/config.toml` をどうしたか。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigOutcome {
    /// 無かったので作った（書いた値）
    Created(Detected),
    /// すでにあったので触らなかった
    AlreadyExists,
}

/// `.gitignore` をどうしたか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitignoreOutcome {
    /// `.gitignore` が無かったので、その1行で作った
    Created,
    /// 1行足した
    Appended,
    /// すでにあったので足さなかった
    AlreadyPresent,
}

/// init の結果。表示は `render` で作る。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitReport {
    /// リポジトリのルート
    pub root: PathBuf,
    pub config: ConfigOutcome,
    pub gitignore: GitignoreOutcome,
    // #19 で `pub prereqs: Prereqs` を足す
}

/// init を実行する。エラーになるのは、リポジトリの外・`--docs-dir` が不正・ファイルを読み書きできないときだけ。
pub fn run(o: &Overrides) -> Result<InitReport> {
    let start = match &o.repo {
        Some(p) => p.clone(),
        None => std::env::current_dir()?,
    };
    let git = Git::discover(&start)?;
    let docs_dir_arg = o.docs_dir.as_deref().map(config::clean_dir).transpose()?;
    let root = git.root().to_path_buf();

    let config = if root.join(CONFIG_FILE).exists() {
        ConfigOutcome::AlreadyExists
    } else {
        let d = detect(&git, docs_dir_arg);
        if write_config(&root, &d)? {
            ConfigOutcome::Created(d)
        } else {
            ConfigOutcome::AlreadyExists
        }
    };
    let gitignore = ensure_gitignore(&root)?;
    Ok(InitReport {
        root,
        config,
        gitignore,
    })
}

/// origin/HEAD が指すブランチ。無ければ main。`Config::load` と同じ判定。
fn detect_public_branch(git: &Git) -> (String, BranchFrom) {
    let head = format!("refs/remotes/{REMOTE}/HEAD");
    let prefix = format!("{REMOTE}/");
    match git
        .text(&["symbolic-ref", "--short", &head])
        .ok()
        .and_then(|s| s.strip_prefix(prefix.as_str()).map(str::to_string))
    {
        Some(b) => (b, BranchFrom::OriginHead),
        None => (DEFAULT_PUBLIC_BRANCH.to_string(), BranchFrom::Default),
    }
}

/// Config::load を通さずに Config のメソッド（detect_docs_dir・read_ref など）を使うための仮の Config。
/// git と public_branch 以外は使わないので、空の値で埋める。
fn probe_config(git: &Git, public_branch: &str) -> Config {
    Config {
        git: git.clone(),
        docs_dir: String::new(),
        docs_dirs: Vec::new(),
        docs_dir_source: "default",
        public_branch: public_branch.to_string(),
        user: String::new(),
        analytics: false,
        config_files: Vec::new(),
    }
}

fn detect(git: &Git, docs_dir_arg: Option<String>) -> Detected {
    let (public_branch, branch_from) = detect_public_branch(git);
    let (docs_dir, docs_dir_from) = match docs_dir_arg {
        Some(d) => (d, DocsDirFrom::Arg),
        None => match probe_config(git, &public_branch).detect_docs_dir() {
            Some(d) => (d, DocsDirFrom::Found),
            None => (DEFAULT_DOCS_DIRS[0].to_string(), DocsDirFrom::Default),
        },
    };
    Detected {
        docs_dir,
        docs_dir_from,
        public_branch,
        branch_from,
    }
}

/// TOML の文字列として正しく引用する。
fn toml_str(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

fn config_toml(d: &Detected) -> String {
    format!(
        "# docs+ の設定（チームで共通。コミットする）。docs-plus init が作りました\n\
         # 人ごとの設定（利用者名など）は .docs-plus/config.local.toml に書きます（コミットしない）\n\
         \n\
         [docs]\n\
         # 文書フォルダ（リポジトリのルートからの相対パス）\n\
         dirs = [{}]\n\
         # 公開ブランチ（正本として読むブランチ）\n\
         public_branch = {}\n",
        toml_str(&d.docs_dir),
        toml_str(&d.public_branch)
    )
}

/// `config.toml` を作る。すでにあれば作らず `Ok(false)`。
fn write_config(root: &Path, d: &Detected) -> Result<bool> {
    use std::io::Write;
    let path = root.join(CONFIG_FILE);
    let fail = |e: std::io::Error| Error::internal(format!("{} を作れません: {e}", path.display()));
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let mut f = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(fail(e)),
    };
    f.write_all(config_toml(d).as_bytes()).map_err(fail)?;
    Ok(true)
}

/// `.gitignore` に足す文字列。すでに行があれば None。existing が None（ファイルが無い）なら、その1行だけの内容。
fn gitignore_addition(existing: Option<&str>) -> Option<String> {
    let Some(text) = existing else {
        return Some(format!("{LOCAL_CONFIG_FILE}\n"));
    };
    let present = text
        .lines()
        .map(str::trim)
        .any(|l| l == LOCAL_CONFIG_FILE || l.strip_prefix('/') == Some(LOCAL_CONFIG_FILE));
    if present {
        return None;
    }
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lead = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        nl
    };
    Some(format!("{lead}{LOCAL_CONFIG_FILE}{nl}"))
}

/// `.gitignore` に `config.local.toml` の行が無ければ足す（追記だけ。ファイルが無ければ作る）。
fn ensure_gitignore(root: &Path) -> Result<GitignoreOutcome> {
    use std::io::Write;
    let path = root.join(GITIGNORE_FILE);
    let existing = match std::fs::read(&path) {
        Ok(b) => Some(String::from_utf8_lossy(&b).into_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(Error::internal(format!(
                "{} を読めません: {e}",
                path.display()
            )));
        }
    };
    let Some(add) = gitignore_addition(existing.as_deref()) else {
        return Ok(GitignoreOutcome::AlreadyPresent);
    };
    let fail = |e: std::io::Error| Error::internal(format!("{} に書けません: {e}", path.display()));
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(fail)?;
    f.write_all(add.as_bytes()).map_err(fail)?;
    Ok(if existing.is_none() {
        GitignoreOutcome::Created
    } else {
        GitignoreOutcome::Appended
    })
}

/// 結果を表示用の文字列にする（節ごとの行を空行でつなぐ。最後は改行で終わる）。
pub fn render(r: &InitReport) -> String {
    let sections: Vec<Vec<String>> = vec![
        vec![format!("docs+ init: {}", r.root.display())],
        files_lines(r),
    ];
    let mut out = sections
        .iter()
        .map(|lines| lines.join("\n"))
        .collect::<Vec<_>>()
        .join("\n\n");
    out.push('\n');
    out
}

fn docs_dir_label(d: &Detected) -> String {
    let dir = if d.docs_dir.is_empty() {
        "リポジトリ全体".to_string()
    } else {
        format!("{}/", d.docs_dir)
    };
    let from = match d.docs_dir_from {
        DocsDirFrom::Arg => "--docs-dir の値",
        DocsDirFrom::Found => "自動で見つけました",
        DocsDirFrom::Default => "見つからないので既定",
    };
    format!("{dir}（{from}）")
}

fn branch_label(d: &Detected) -> String {
    let from = match d.branch_from {
        BranchFrom::OriginHead => "origin/HEAD が指すブランチ",
        BranchFrom::Default => "origin/HEAD が無いので既定",
    };
    format!("{}（{from}）", d.public_branch)
}

/// 「設定ファイル」の節の行。
fn files_lines(r: &InitReport) -> Vec<String> {
    let mut lines = vec!["設定ファイル:".to_string()];
    let mut changed = false;
    match &r.config {
        ConfigOutcome::Created(d) => {
            changed = true;
            lines.push(format!("  作りました: {CONFIG_FILE}"));
            lines.push(format!("    文書フォルダ: {}", docs_dir_label(d)));
            lines.push(format!("    公開ブランチ: {}", branch_label(d)));
        }
        ConfigOutcome::AlreadyExists => lines.push(format!(
            "  作りませんでした: {CONFIG_FILE} はすでにあります（上書きしません）"
        )),
    }
    match r.gitignore {
        GitignoreOutcome::Created => {
            changed = true;
            lines.push(format!(
                "  作りました: {GITIGNORE_FILE}（{LOCAL_CONFIG_FILE} の1行）"
            ));
        }
        GitignoreOutcome::Appended => {
            changed = true;
            lines.push(format!(
                "  足しました: {GITIGNORE_FILE} に {LOCAL_CONFIG_FILE}"
            ));
        }
        GitignoreOutcome::AlreadyPresent => lines.push(format!(
            "  足しませんでした: {GITIGNORE_FILE} にはすでに {LOCAL_CONFIG_FILE} があります"
        )),
    }
    if changed {
        lines.push(format!(
            "  作ったファイル・足した行はコミットしてください（{CONFIG_FILE} はチームで共通の設定です）"
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::testutil::{TestRepo, git};

    fn ov(p: &Path) -> Overrides {
        Overrides {
            repo: Some(p.to_path_buf()),
            ..Default::default()
        }
    }

    fn created(r: &InitReport) -> &Detected {
        match &r.config {
            ConfigOutcome::Created(d) => d,
            other => panic!("created ではありません: {other:?}"),
        }
    }

    #[test]
    fn creates_config_with_detected_values() {
        let repo = TestRepo::new();
        repo.commit_files(&[("documents/a.md", "# a\n")], "docs");
        let r = run(&ov(&repo.clone)).unwrap();
        assert_eq!(
            r.config,
            ConfigOutcome::Created(Detected {
                docs_dir: "documents".into(),
                docs_dir_from: DocsDirFrom::Found,
                public_branch: "main".into(),
                branch_from: BranchFrom::OriginHead,
            })
        );
        let cfg = Config::load(&ov(&repo.clone)).unwrap();
        assert_eq!(cfg.docs_dir, "documents");
        assert_eq!(cfg.docs_dir_source, "config");
        assert_eq!(cfg.public_branch, "main");
        assert_eq!(cfg.config_files.len(), 1);
    }

    #[test]
    fn keeps_existing_config() {
        let repo = TestRepo::new();
        let p = repo.clone.join(CONFIG_FILE);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "これは壊れた = [設定\n").unwrap();
        let r = run(&ov(&repo.clone)).unwrap();
        assert_eq!(r.config, ConfigOutcome::AlreadyExists);
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "これは壊れた = [設定\n"
        );
    }

    #[test]
    fn default_docs_dir_when_not_found() {
        let repo = TestRepo::new();
        let r = run(&ov(&repo.clone)).unwrap();
        let d = created(&r);
        assert_eq!(d.docs_dir, "documents");
        assert_eq!(d.docs_dir_from, DocsDirFrom::Default);
    }

    #[test]
    fn creates_config_without_commits() {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init", "-q", "-b", "main"]);
        std::fs::create_dir_all(tmp.path().join("Documents")).unwrap();
        std::fs::write(tmp.path().join("Documents/a.md"), "# a\n").unwrap();
        let r = run(&ov(tmp.path())).unwrap();
        assert_eq!(
            *created(&r),
            Detected {
                docs_dir: "Documents".into(),
                docs_dir_from: DocsDirFrom::Found,
                public_branch: "main".into(),
                branch_from: BranchFrom::Default,
            }
        );
    }

    #[test]
    fn uses_docs_dir_option_and_rejects_bad_one() {
        let repo = TestRepo::new();
        let o = Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: Some("knowledge".into()),
        };
        let r = run(&o).unwrap();
        assert_eq!(created(&r).docs_dir, "knowledge");
        assert_eq!(created(&r).docs_dir_from, DocsDirFrom::Arg);
        let text = std::fs::read_to_string(repo.clone.join(CONFIG_FILE)).unwrap();
        let t: toml::Table = text.parse().unwrap();
        assert_eq!(t["docs"]["dirs"][0].as_str(), Some("knowledge"));

        let bad = TestRepo::new();
        let o = Overrides {
            repo: Some(bad.clone.clone()),
            docs_dir: Some("../x".into()),
        };
        assert!(run(&o).is_err());
        assert!(!bad.clone.join(".docs-plus").exists());
        assert!(!bad.clone.join(".gitignore").exists());
    }

    #[test]
    fn writes_to_repo_root_from_subfolder() {
        let repo = TestRepo::new();
        let sub = repo.clone.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        run(&ov(&sub)).unwrap();
        assert!(repo.clone.join(CONFIG_FILE).exists());
        assert!(!sub.join(".docs-plus").exists());
    }

    #[test]
    fn auto_public_branch_matches_config_load() {
        let repo = TestRepo::new();
        let g = Git::discover(&repo.clone).unwrap();
        let loaded = || Config::load(&ov(&repo.clone)).unwrap().public_branch;
        assert_eq!(
            detect_public_branch(&g),
            ("main".into(), BranchFrom::OriginHead)
        );
        assert_eq!(loaded(), "main");

        git(&repo.clone, &["push", "-q", "origin", "HEAD:trunk"]);
        git(&repo.clone, &["remote", "set-head", "origin", "trunk"]);
        assert_eq!(
            detect_public_branch(&g),
            ("trunk".into(), BranchFrom::OriginHead)
        );
        assert_eq!(loaded(), "trunk");

        git(&repo.clone, &["remote", "set-head", "origin", "-d"]);
        assert_eq!(
            detect_public_branch(&g),
            ("main".into(), BranchFrom::Default)
        );
        assert_eq!(loaded(), "main");
    }

    #[test]
    fn config_toml_quotes_values() {
        let d = Detected {
            docs_dir: "a\"b".into(),
            docs_dir_from: DocsDirFrom::Arg,
            public_branch: "x\\y".into(),
            branch_from: BranchFrom::Default,
        };
        let t: toml::Table = config_toml(&d).parse().unwrap();
        assert_eq!(t["docs"]["dirs"][0].as_str(), Some("a\"b"));
        assert_eq!(t["docs"]["public_branch"].as_str(), Some("x\\y"));
    }

    #[test]
    fn gitignore_addition_cases() {
        let l = LOCAL_CONFIG_FILE;
        assert_eq!(gitignore_addition(None), Some(format!("{l}\n")));
        assert_eq!(gitignore_addition(Some("")), Some(format!("{l}\n")));
        assert_eq!(
            gitignore_addition(Some("target/\n")),
            Some(format!("{l}\n"))
        );
        assert_eq!(
            gitignore_addition(Some("target/")),
            Some(format!("\n{l}\n"))
        );
        assert_eq!(
            gitignore_addition(Some("target/\r\n")),
            Some(format!("{l}\r\n"))
        );
        assert_eq!(
            gitignore_addition(Some("a\r\nb")),
            Some(format!("\r\n{l}\r\n"))
        );
        assert_eq!(gitignore_addition(Some(&format!("a\n{l}\n"))), None);
        assert_eq!(gitignore_addition(Some(&format!("/{l}\n"))), None);
        assert_eq!(gitignore_addition(Some(&format!("a\r\n  {l}  \r\n"))), None);
        assert_eq!(gitignore_addition(Some(&format!("{l}\r"))), None);
        assert_eq!(
            gitignore_addition(Some(&format!("# {l}\n"))),
            Some(format!("{l}\n"))
        );
    }

    #[test]
    fn ensure_gitignore_creates_appends_and_skips() {
        let l = LOCAL_CONFIG_FILE;
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join(GITIGNORE_FILE);
        assert_eq!(
            ensure_gitignore(tmp.path()).unwrap(),
            GitignoreOutcome::Created
        );
        assert_eq!(std::fs::read_to_string(&p).unwrap(), format!("{l}\n"));

        std::fs::write(&p, "target/\n").unwrap();
        assert_eq!(
            ensure_gitignore(tmp.path()).unwrap(),
            GitignoreOutcome::Appended
        );
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            format!("target/\n{l}\n")
        );

        assert_eq!(
            ensure_gitignore(tmp.path()).unwrap(),
            GitignoreOutcome::AlreadyPresent
        );
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text.lines().filter(|x| *x == l).count(), 1);
    }

    fn sample_report(config: ConfigOutcome, gitignore: GitignoreOutcome) -> InitReport {
        InitReport {
            root: PathBuf::from("/tmp/work"),
            config,
            gitignore,
        }
    }

    #[test]
    fn render_shows_created_files_and_values() {
        let d = Detected {
            docs_dir: "documents".into(),
            docs_dir_from: DocsDirFrom::Found,
            public_branch: "main".into(),
            branch_from: BranchFrom::OriginHead,
        };
        let out = render(&sample_report(
            ConfigOutcome::Created(d),
            GitignoreOutcome::Appended,
        ));
        for want in [
            "作りました: .docs-plus/config.toml",
            "文書フォルダ: documents/（自動で見つけました）",
            "公開ブランチ: main（origin/HEAD が指すブランチ）",
            "足しました:",
            "コミットしてください",
        ] {
            assert!(out.contains(want), "{want} が無い:\n{out}");
        }
        assert!(out.ends_with('\n'));
    }

    #[test]
    fn render_shows_existing_files() {
        let out = render(&sample_report(
            ConfigOutcome::AlreadyExists,
            GitignoreOutcome::AlreadyPresent,
        ));
        assert!(out.contains("すでにあります"), "{out}");
        assert!(out.contains("足しませんでした"), "{out}");
        assert!(!out.contains("コミットしてください"), "{out}");
    }
}
