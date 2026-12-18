//! `docs+ init`。導入の最初の一歩: `.docs-plus/config.toml` を作り、
//! `.docs-plus/config.local.toml` を `.gitignore` に足す。
//!
//! - 成否は `Config::load` に頼らない（注意を出すためにだけ呼び、エラーでも止めない。設定ファイルが壊れていても、コミットが無くても動く）。
//!   自動判定は `Config::load` と同じ関数を使う（`config::detect_docs_dir`・`config::origin_head_branch`）。
//! - すでにあるものは書き換えない（`config.toml` は作るだけ、`.gitignore` は1行足すだけ）。
//! - ネットワークに出ない（fetch・push をしない）。状態 DB（`.git/docs-plus/`）も作らない。

use std::path::{Path, PathBuf};

use crate::config::{
    self, CONFIG_FILE, DEFAULT_DOCS_DIRS, DEFAULT_PUBLIC_BRANCH, LOCAL_CONFIG_FILE, Overrides,
};
use crate::error::{Error, Result};
use crate::git::Git;

/// `.gitignore` の場所（リポジトリのルートから）。
pub const GITIGNORE_FILE: &str = ".gitignore";

/// 文書フォルダをどう決めたか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DocsDirFrom {
    /// `--docs-dir` の値
    Arg,
    /// 公開ブランチの直下（無ければ作業ツリー）で見つけた
    Found,
    /// 見つからないので既定（`DEFAULT_DOCS_DIRS[0]` = documents）。
    /// `config.toml` には `dirs` を書かず（コメントアウト）、`Config::load` の自動判定に任せる
    Default,
}

/// 公開ブランチをどう決めたか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchFrom {
    /// origin/HEAD が指すブランチ
    OriginHead,
    /// origin/HEAD が無いので既定（main）。
    /// `config.toml` には `public_branch` を書かず（コメントアウト）、`Config::load` の自動判定に任せる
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
    /// UTF-8 として読めない（UTF-16 など）ので、触らなかった。手で足してもらう
    NotUtf8,
}

/// init の結果。表示は `render` で作る。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitReport {
    /// リポジトリのルート
    pub root: PathBuf,
    pub config: ConfigOutcome,
    pub gitignore: GitignoreOutcome,
    /// `--docs-dir` が指定されたが、設定ファイルがすでにあるので使わなかった
    pub docs_dir_arg_unused: bool,
    /// 設定（`config.toml`・`config.local.toml`）を `Config::load` で読めなかったときのエラー。
    /// init は止めず、表示で知らせる（status や search などは同じエラーで止まる）
    pub config_warning: Option<String>,
    /// `.gitignore` の確認で見つけた問題（`config.toml` が無視される・`config.local.toml` が無視されない）
    pub ignore_warnings: Vec<String>,
    /// 公開ブランチ（監査ワークフローの例の push 対象に使う）。
    /// `config.toml` の値（`config.local.toml` は見ない）、無いか読めなければ自動判定（origin/HEAD → main）
    pub public_branch: String,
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
    let gitignore = match ensure_gitignore(&root) {
        Ok(g) => g,
        Err(e) => {
            // 途中で失敗したとき、何ができているかが分かるようにする
            return Err(match &config {
                ConfigOutcome::Created(_) => {
                    Error::internal(format!("{}（{CONFIG_FILE} は作りました）", e.message))
                }
                ConfigOutcome::AlreadyExists => e,
            });
        }
    };
    let docs_dir_arg_unused =
        o.docs_dir.is_some() && matches!(config, ConfigOutcome::AlreadyExists);
    let ignore_warnings = check_ignore(&root);
    // 監査の例はチームで共有するので、config.toml だけを見る（人ごとの config.local.toml は混ぜない）。
    // 読めなければ自動判定の値を使う（読めないことは config_warning で知らせる）
    let public_branch = match &config {
        ConfigOutcome::Created(d) => d.public_branch.clone(),
        ConfigOutcome::AlreadyExists => {
            let shared = config::shared_public_branch(&git).ok().flatten();
            config::resolve_public_branch(&git, shared.as_deref())
        }
    };
    // 警告は、ほかのコマンドと同じく Config::load で確かめる（TOML の構文・dirs の値・config.local.toml）。
    // --docs-dir は渡さない（設定の dirs が不正でも、引数の値で隠れないように）
    let config_warning = config::Config::load(&Overrides {
        repo: Some(root.clone()),
        docs_dir: None,
    })
    .err()
    .map(|e| {
        format!(
            "{}\n直さないと、status や search などがこのエラーで止まります",
            e.message.trim_end()
        )
    });
    Ok(InitReport {
        root,
        config,
        gitignore,
        docs_dir_arg_unused,
        config_warning,
        ignore_warnings,
        public_branch,
    })
}

/// origin/HEAD が指すブランチ。無ければ main。`Config::load` と同じ判定。
fn detect_public_branch(git: &Git) -> (String, BranchFrom) {
    match config::origin_head_branch(git) {
        Some(b) => (b, BranchFrom::OriginHead),
        None => (DEFAULT_PUBLIC_BRANCH.to_string(), BranchFrom::Default),
    }
}

fn detect(git: &Git, docs_dir_arg: Option<String>) -> Detected {
    let (public_branch, branch_from) = detect_public_branch(git);
    let (docs_dir, docs_dir_from) = match docs_dir_arg {
        Some(d) => (d, DocsDirFrom::Arg),
        None => match config::detect_docs_dir(git, &public_branch) {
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
    // 見つからなかったときは dirs を固定しない（あとで documents/ ができても自動で探せるように）
    let dirs = if d.docs_dir_from == DocsDirFrom::Default {
        format!(
            "# 書かなければ自動で探します（documents/ か Documents/）。決めたいときは外して書きます\n\
             # dirs = [{}]\n",
            toml_str(&d.docs_dir)
        )
    } else {
        format!("dirs = [{}]\n", toml_str(&d.docs_dir))
    };
    // origin/HEAD が無いときも固定しない（あとで origin/HEAD ができたら、それに従うように）
    let branch = if d.branch_from == BranchFrom::Default {
        format!(
            "# 書かなければ origin/HEAD が指すブランチ（無ければ main）。決めたいときは外して書きます\n\
             # public_branch = {}\n",
            toml_str(&d.public_branch)
        )
    } else {
        format!("public_branch = {}\n", toml_str(&d.public_branch))
    };
    format!(
        "# docs+ の設定（チームで共通。コミットする）。docs-plus init が作りました\n\
         # 人ごとの設定（利用者名など）は .docs-plus/config.local.toml に書きます（コミットしない）\n\
         \n\
         [docs]\n\
         # 文書フォルダ（リポジトリのルートからの相対パス）\n\
         {dirs}\
         # 公開ブランチ（正本として読むブランチ）\n\
         {branch}"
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
    let text = config_toml(d);
    create_new_file(&path, |f| f.write_all(text.as_bytes())).map_err(fail)
}

/// 無ければ作って `write` で書く。すでにあれば何もせず `Ok(false)`。
/// 書く途中で失敗したら、作ったファイルを消してからエラーを返す（壊れたファイルを残さない）。
fn create_new_file(
    path: &Path,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<bool> {
    let mut f = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(e),
    };
    if let Err(e) = write(&mut f).and_then(|()| f.sync_all()) {
        drop(f);
        return Err(write_failed(path, e, std::fs::remove_file(path)));
    }
    Ok(true)
}

/// 書き込みに失敗したときのエラー。作りかけのファイルも消せなかったら、そのことを足す
/// （黙っていると、やり直しても「すでにあります」になり、壊れたファイルが残る）。
fn write_failed(path: &Path, e: std::io::Error, removed: std::io::Result<()>) -> std::io::Error {
    match removed {
        Ok(()) => e,
        Err(r) => std::io::Error::new(
            e.kind(),
            format!(
                "{e}。作りかけの {} が残っています。消してからやり直してください（消せなかった理由: {r}）",
                path.display()
            ),
        ),
    }
}

/// `.gitignore` に足す文字列。すでに行があれば None。existing が None（ファイルが無い）なら、その1行だけの内容。
fn gitignore_addition(existing: Option<&str>) -> Option<String> {
    let Some(text) = existing else {
        return Some(format!("{LOCAL_CONFIG_FILE}\n"));
    };
    // 先頭の BOM は行の一部ではない
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    // git が取り除くのは行末の空白だけ（行頭に空白がある行はルールとして効かない）
    let present = text
        .lines()
        .map(str::trim_end)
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
        Ok(b) => match String::from_utf8(b) {
            Ok(s) => Some(s),
            Err(_) => return Ok(GitignoreOutcome::NotUtf8),
        },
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

/// `git -C <root> <args>` の終了コードを、0 = Some(true)、1 = Some(false)、それ以外 = None にする。
fn git_yes_no(root: &Path, args: &[&str]) -> Option<bool> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?;
    match out.code() {
        Some(0) => Some(true),
        Some(1) => Some(false),
        _ => None,
    }
}

/// `git check-ignore -q` の結果。無視される = Some(true)、されない = Some(false)、分からない = None。
/// コミット済みのファイルは、.gitignore の行に当たっても「無視されない」になる。
fn is_ignored(root: &Path, rel: &str) -> Option<bool> {
    git_yes_no(root, &["check-ignore", "-q", "--", rel])
}

/// .gitignore などの行だけで判定した結果（コミット済みかどうかは見ない）。
fn is_ignored_by_rules(root: &Path, rel: &str) -> Option<bool> {
    git_yes_no(root, &["check-ignore", "-q", "--no-index", "--", rel])
}

/// コミット済み（インデックスにある）か。
fn is_tracked(root: &Path, rel: &str) -> Option<bool> {
    git_yes_no(root, &["ls-files", "--error-unmatch", "--", rel])
}

/// `.gitignore`（と他の除外設定）の結果、`config.toml` がコミットでき、`config.local.toml` がコミットされないかを確かめる。
/// おかしければ警告の文を返す（ファイルは書き換えない）。
fn check_ignore(root: &Path) -> Vec<String> {
    let mut w = Vec::new();
    if is_ignored(root, CONFIG_FILE) == Some(true) {
        w.push(format!(
            "{CONFIG_FILE} が git に無視されます（.gitignore の {} のような広い書き方に注意）。チームで共有するため、.gitignore を直して無視されないようにしてください",
            ".docs-plus/"
        ));
    }
    // すでにコミットされていると、.gitignore を直しても無視されない。先に確かめて、案内を分ける
    if is_tracked(root, LOCAL_CONFIG_FILE) == Some(true) {
        // :/ はリポジトリのルートからのパス（サブフォルダで打っても通る）。cmd.exe では単引用符が引用にならないので囲まない
        w.push(format!(
            "{LOCAL_CONFIG_FILE} がすでにコミットされています。.gitignore の行はコミット済みのファイルには効きません。\n\
             git rm --cached :/{LOCAL_CONFIG_FILE} でコミットから外してください（自分の手元のファイルは残ります。コミットすると、ほかの人の手元からは pull で消えます。手で変えている人は pull が止まるので、ファイルを退避して pull し、あとで戻してもらってください）"
        ));
    }
    if is_ignored_by_rules(root, LOCAL_CONFIG_FILE) == Some(false) {
        w.push(format!(
            "{LOCAL_CONFIG_FILE} が git に無視されません（後ろの行の否定などが原因かもしれません）。人ごとの設定を誤ってコミットしないよう、.gitignore を確かめてください"
        ));
    }
    w
}

/// 監査ワークフローの例（`init-examples/audit.yml`）。push の対象を公開ブランチにして返す。
pub fn audit_workflow(public_branch: &str) -> String {
    const TEMPLATE: &str = include_str!("init-examples/audit.yml");
    // テンプレートの push の対象（1か所だけ）を、init が判定した公開ブランチの名前に置き換えて表示する。
    // テンプレートのコメントは利用者向けなので、この置き換えの前提はここにだけ書く。
    const PLACEHOLDER: &str = "branches: [main]";
    debug_assert_eq!(TEMPLATE.matches(PLACEHOLDER).count(), 1);
    TEMPLATE.replacen(
        PLACEHOLDER,
        &format!("branches: [{}]", yaml_str(public_branch)),
        1,
    )
}

/// YAML の文字列。ブランチ名としてよくある形（英字で始まり、英数字と `._/-` だけ）はそのまま、
/// それ以外（数字で始まる・true などの予約語・記号を含む）は単引用符で囲む。
fn yaml_str(s: &str) -> String {
    const RESERVED: [&str; 11] = [
        "true", "false", "null", "yes", "no", "on", "off", "y", "n", "~", "",
    ];
    let plain = s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
        && !RESERVED.contains(&s.to_ascii_lowercase().as_str());
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "''"))
    }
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
        DocsDirFrom::Default => {
            return "見つからないので既定（設定には書かず、自動で探します）".to_string();
        }
    };
    format!("{dir}（{from}）")
}

fn branch_label(d: &Detected) -> String {
    let from = match d.branch_from {
        BranchFrom::OriginHead => "origin/HEAD が指すブランチ",
        BranchFrom::Default => "origin/HEAD が無いので既定。設定には書かず、自動で決めます",
    };
    format!("{}（{from}）", d.public_branch)
}

/// 「注意:」の行。複数行の文（TOML のエラーなど）は、続きの行を字下げする。
fn note(w: &str) -> String {
    format!("  注意: {}", w.trim_end().replace('\n', "\n    "))
}

/// 「設定ファイル」の節の行。
fn files_lines(r: &InitReport) -> Vec<String> {
    let mut lines = vec!["設定ファイル:".to_string()];
    let mut to_commit: Vec<&str> = Vec::new();
    match &r.config {
        ConfigOutcome::Created(d) => {
            to_commit.push(CONFIG_FILE);
            lines.push(format!("  作りました: {CONFIG_FILE}"));
            lines.push(format!("    文書フォルダ: {}", docs_dir_label(d)));
            lines.push(format!("    公開ブランチ: {}", branch_label(d)));
        }
        ConfigOutcome::AlreadyExists => {
            lines.push(format!(
                "  作りませんでした: {CONFIG_FILE} はすでにあります（上書きしません）"
            ));
            if r.docs_dir_arg_unused {
                lines.push(
                    "  --docs-dir は使いませんでした（設定ファイルがすでにあるため）".to_string(),
                );
            }
        }
    }
    // 作ったときも、config.local.toml が壊れていれば知らせる
    if let Some(w) = &r.config_warning {
        lines.push(note(w));
    }
    match r.gitignore {
        GitignoreOutcome::Created => {
            to_commit.push(GITIGNORE_FILE);
            lines.push(format!(
                "  作りました: {GITIGNORE_FILE}（{LOCAL_CONFIG_FILE} の1行）"
            ));
        }
        GitignoreOutcome::Appended => {
            to_commit.push(GITIGNORE_FILE);
            lines.push(format!(
                "  足しました: {GITIGNORE_FILE} に {LOCAL_CONFIG_FILE}"
            ));
        }
        GitignoreOutcome::AlreadyPresent => lines.push(format!(
            "  足しませんでした: {GITIGNORE_FILE} にはすでに {LOCAL_CONFIG_FILE} があります"
        )),
        GitignoreOutcome::NotUtf8 => lines.push(format!(
            "  足せませんでした: {GITIGNORE_FILE} が UTF-8 として読めません。手で {LOCAL_CONFIG_FILE} の1行を足してください"
        )),
    }
    for w in &r.ignore_warnings {
        lines.push(note(w));
    }
    if !to_commit.is_empty() {
        let tail = if to_commit.contains(&CONFIG_FILE) {
            format!("（{CONFIG_FILE} はチームで共通の設定です）")
        } else {
            String::new()
        };
        lines.push(format!(
            "  コミットしてください: {}{tail}",
            to_commit.join("、")
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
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
        // origin/HEAD が無いときは public_branch を書かない（あとで origin/HEAD ができたら従う）
        let text = std::fs::read_to_string(tmp.path().join(CONFIG_FILE)).unwrap();
        let t: toml::Table = text.parse().unwrap();
        assert!(t["docs"].as_table().unwrap().get("public_branch").is_none());
        assert!(
            render(&r).contains(
                "公開ブランチ: main（origin/HEAD が無いので既定。設定には書かず、自動で決めます）"
            ),
            "{}",
            render(&r)
        );
    }

    #[test]
    fn default_public_branch_follows_origin_head_later() {
        // git init → remote add → push で作ったリポジトリ（origin/HEAD なし）
        let repo = TestRepo::new();
        git(&repo.clone, &["remote", "set-head", "origin", "-d"]);
        let r = run(&ov(&repo.clone)).unwrap();
        assert_eq!(created(&r).branch_from, BranchFrom::Default);
        let load = || Config::load(&ov(&repo.clone)).unwrap().public_branch;
        assert_eq!(load(), "main");
        // あとで origin/HEAD ができたら、設定ファイルの値ではなくそれに従う
        git(&repo.clone, &["push", "-q", "origin", "HEAD:trunk"]);
        git(&repo.clone, &["remote", "set-head", "origin", "trunk"]);
        assert_eq!(load(), "trunk");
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

    /// `--docs-dir` が Windows で使えない名前なら、設定ファイルを作る前に断る
    #[test]
    fn rejects_windows_invalid_docs_dir_option() {
        for (dir, why) in [
            ("con", "Windows の予約名"),
            ("docs/aux", "Windows の予約名"),
            ("conin$", "Windows の予約名"),
            ("a:b", "Windows で使えない文字"),
            ("docs.", "`.` か空白で終わる"),
        ] {
            let bad = TestRepo::new();
            let e = run(&Overrides {
                repo: Some(bad.clone.clone()),
                docs_dir: Some(dir.into()),
            })
            .unwrap_err();
            assert_eq!(e.code, crate::error::Code::InvalidArgument, "{dir}: {e}");
            assert!(e.message.contains(why), "{dir}: {e}");
            assert!(!bad.clone.join(".docs-plus").exists(), "{dir}");
            assert!(!bad.clone.join(".gitignore").exists(), "{dir}");
        }
    }

    /// `--docs-dir` が git の拒む名前か先頭が `.docs-plus` なら、設定ファイルを作る前に断る
    #[test]
    fn rejects_docs_dir_option_git_rejects_or_docs_plus_dir() {
        for (dir, why) in [
            ("a//b", "空のフォルダ名"),
            (".git", "`.git` の別名"),
            (".GIT.", "`.git` の別名"),
            (".docs-plus", "`.docs-plus`"),
            ("git~1", "`.git` の別名"),
            ("\u{200c}git~1", "`.git` の別名"),
            ("git\u{200c}~1", "`.git` の別名"),
            ("docs/GIT~1\u{feff}", "`.git` の別名"),
        ] {
            let bad = TestRepo::new();
            let e = run(&Overrides {
                repo: Some(bad.clone.clone()),
                docs_dir: Some(dir.into()),
            })
            .unwrap_err();
            assert_eq!(e.code, crate::error::Code::InvalidArgument, "{dir}: {e}");
            assert!(e.message.contains(why), "{dir}: {e}");
            assert!(!bad.clone.join(".docs-plus").exists(), "{dir}");
            assert!(!bad.clone.join(".gitignore").exists(), "{dir}");
        }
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
    fn config_toml_full_text() {
        let pinned = Detected {
            docs_dir: "documents".into(),
            docs_dir_from: DocsDirFrom::Found,
            public_branch: "trunk".into(),
            branch_from: BranchFrom::OriginHead,
        };
        assert_eq!(
            config_toml(&pinned),
            "# docs+ の設定（チームで共通。コミットする）。docs-plus init が作りました\n\
             # 人ごとの設定（利用者名など）は .docs-plus/config.local.toml に書きます（コミットしない）\n\
             \n\
             [docs]\n\
             # 文書フォルダ（リポジトリのルートからの相対パス）\n\
             dirs = [\"documents\"]\n\
             # 公開ブランチ（正本として読むブランチ）\n\
             public_branch = \"trunk\"\n"
        );
        let auto = Detected {
            docs_dir: "documents".into(),
            docs_dir_from: DocsDirFrom::Default,
            public_branch: "main".into(),
            branch_from: BranchFrom::Default,
        };
        assert_eq!(
            config_toml(&auto),
            "# docs+ の設定（チームで共通。コミットする）。docs-plus init が作りました\n\
             # 人ごとの設定（利用者名など）は .docs-plus/config.local.toml に書きます（コミットしない）\n\
             \n\
             [docs]\n\
             # 文書フォルダ（リポジトリのルートからの相対パス）\n\
             # 書かなければ自動で探します（documents/ か Documents/）。決めたいときは外して書きます\n\
             # dirs = [\"documents\"]\n\
             # 公開ブランチ（正本として読むブランチ）\n\
             # 書かなければ origin/HEAD が指すブランチ（無ければ main）。決めたいときは外して書きます\n\
             # public_branch = \"main\"\n"
        );
        let t: toml::Table = config_toml(&auto).parse().unwrap();
        assert!(t["docs"].as_table().unwrap().is_empty());
    }

    #[test]
    fn create_new_file_removes_partial_file_on_error() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("config.toml");
        let e = create_new_file(&p, |f| {
            f.write_all(b"[docs]\n")?;
            Err(std::io::Error::other("ディスクがいっぱい"))
        })
        .unwrap_err();
        assert_eq!(e.to_string(), "ディスクがいっぱい");
        assert!(!p.exists());
        // 消したので、次は作れる
        assert!(create_new_file(&p, |f| f.write_all(b"a")).unwrap());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a");
        // すでにあれば触らない
        assert!(!create_new_file(&p, |f| f.write_all(b"b")).unwrap());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a");
    }

    #[test]
    fn write_failed_reports_leftover_file() {
        let p = Path::new("x/config.toml");
        let e = || std::io::Error::other("ディスクがいっぱい");
        assert_eq!(
            write_failed(p, e(), Ok(())).to_string(),
            "ディスクがいっぱい"
        );
        let msg = write_failed(p, e(), Err(std::io::Error::other("使用中"))).to_string();
        assert!(msg.starts_with("ディスクがいっぱい。"), "{msg}");
        assert!(
            msg.contains(&format!(
                "作りかけの {} が残っています。消してからやり直してください",
                p.display()
            )),
            "{msg}"
        );
        assert!(msg.contains("使用中"), "{msg}");
    }

    #[test]
    fn existing_config_branch_ignores_local_config() {
        let repo = TestRepo::new();
        run(&ov(&repo.clone)).unwrap();
        // 人ごとの public_branch は、チームで共有する監査の例に入れない
        std::fs::write(
            repo.clone.join(LOCAL_CONFIG_FILE),
            "[docs]\npublic_branch = \"mine\"\n",
        )
        .unwrap();
        let r = run(&ov(&repo.clone)).unwrap();
        assert_eq!(r.config, ConfigOutcome::AlreadyExists);
        assert_eq!(r.public_branch, "main");
        assert_eq!(r.config_warning, None);
        // config.toml の値は使う
        std::fs::write(
            repo.clone.join(CONFIG_FILE),
            "[docs]\npublic_branch = \" trunk \"\n",
        )
        .unwrap();
        assert_eq!(run(&ov(&repo.clone)).unwrap().public_branch, "trunk");
    }

    #[test]
    fn warns_about_broken_local_config_even_when_created() {
        let repo = TestRepo::new();
        let p = repo.clone.join(LOCAL_CONFIG_FILE);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "[docs\n").unwrap();
        let r = run(&ov(&repo.clone)).unwrap();
        assert!(matches!(r.config, ConfigOutcome::Created(_)));
        let w = r.config_warning.as_deref().unwrap();
        assert!(w.contains("config.local.toml"), "{w}");
        let out = render(&r);
        assert!(out.contains("  注意: "), "{out}");
    }

    #[test]
    fn warns_about_invalid_dirs_but_not_hidden_by_docs_dir_arg() {
        let repo = TestRepo::new();
        let p = repo.clone.join(CONFIG_FILE);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "[docs]\ndirs = [\"../x\"]\npublic_branch = \"trunk\"\n").unwrap();
        let o = Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: Some("documents".into()),
        };
        let r = run(&o).unwrap();
        assert!(r.config_warning.is_some());
        // 公開ブランチは config.toml から取る（警告とは別）
        assert_eq!(r.public_branch, "trunk");
    }

    #[test]
    fn warns_about_broken_existing_config() {
        let repo = TestRepo::new();
        let p = repo.clone.join(CONFIG_FILE);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "[docs]\npublic_branh = \"trunk\"\n").unwrap();
        let r = run(&ov(&repo.clone)).unwrap();
        assert_eq!(r.public_branch, "main");
        let w = r.config_warning.as_deref().unwrap();
        assert!(w.contains("config.toml を読めません"), "{w}");
        assert!(w.contains("public_branh"), "{w}");
        let out = render(&r);
        let lines: Vec<&str> = out.lines().collect();
        let i = lines
            .iter()
            .position(|l| l.starts_with("  注意: ") && l.contains("config.toml を読めません"))
            .unwrap_or_else(|| panic!("{out}"));
        assert!(lines[i - 1].contains("作りませんでした"), "{out}");
        // 続きの行は字下げされ、最後にどうすればよいかを書く
        let rest: Vec<&str> = lines[i + 1..]
            .iter()
            .copied()
            .take_while(|l| l.starts_with("    "))
            .collect();
        assert!(!rest.is_empty(), "{out}");
        assert_eq!(
            rest.last(),
            Some(&"    直さないと、status や search などがこのエラーで止まります"),
            "{out}"
        );
    }

    #[test]
    fn audit_workflow_uses_public_branch() {
        let yaml =
            |b: &str| -> serde_json::Value { serde_saphyr::from_str(&audit_workflow(b)).unwrap() };
        for b in ["main", "trunk", "release/v1", "1.0", "true", "it's", "a b"] {
            assert_eq!(
                yaml(b)["on"]["push"]["branches"],
                serde_json::json!([b]),
                "{b}"
            );
        }
        assert!(audit_workflow("trunk").contains("    branches: [trunk]\n"));
        assert!(audit_workflow("1.0").contains("    branches: ['1.0']\n"));
        assert!(audit_workflow("it's").contains("    branches: ['it''s']\n"));
    }

    #[test]
    fn config_toml_quotes_values() {
        let d = Detected {
            docs_dir: "a\"b".into(),
            docs_dir_from: DocsDirFrom::Arg,
            public_branch: "x\\y".into(),
            branch_from: BranchFrom::OriginHead,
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
        assert_eq!(gitignore_addition(Some(&format!("a\r\n{l}  \r\n"))), None);
        // 行頭の空白は git が取り除かない（ルールとして効かない）ので、無いものとして足す
        assert_eq!(
            gitignore_addition(Some(&format!("a\r\n  {l}  \r\n"))),
            Some(format!("{l}\r\n"))
        );
        assert_eq!(
            gitignore_addition(Some(&format!("\t{l}\n"))),
            Some(format!("{l}\n"))
        );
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
            docs_dir_arg_unused: false,
            config_warning: None,
            ignore_warnings: Vec::new(),
            public_branch: "main".into(),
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
        assert_eq!(
            out,
            "docs+ init: /tmp/work\n\
             \n\
             設定ファイル:\n  \
             作りました: .docs-plus/config.toml\n    \
             文書フォルダ: documents/（自動で見つけました）\n    \
             公開ブランチ: main（origin/HEAD が指すブランチ）\n  \
             足しました: .gitignore に .docs-plus/config.local.toml\n  \
             コミットしてください: .docs-plus/config.toml、.gitignore（.docs-plus/config.toml はチームで共通の設定です）\n"
        );
    }

    #[test]
    fn render_shows_existing_files() {
        let out = render(&sample_report(
            ConfigOutcome::AlreadyExists,
            GitignoreOutcome::AlreadyPresent,
        ));
        assert_eq!(
            out,
            "docs+ init: /tmp/work\n\
             \n\
             設定ファイル:\n  \
             作りませんでした: .docs-plus/config.toml はすでにあります（上書きしません）\n  \
             足しませんでした: .gitignore にはすでに .docs-plus/config.local.toml があります\n"
        );
    }

    #[test]
    fn default_docs_dir_is_not_pinned_in_config() {
        let repo = TestRepo::new();
        let r = run(&ov(&repo.clone)).unwrap();
        assert_eq!(created(&r).docs_dir_from, DocsDirFrom::Default);
        let text = std::fs::read_to_string(repo.clone.join(CONFIG_FILE)).unwrap();
        assert_eq!(text, config_toml(created(&r)));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 9, "{text}");
        assert_eq!(lines[6], "# dirs = [\"documents\"]", "{text}");
        assert_eq!(lines[8], "public_branch = \"main\"", "{text}");
        assert!(text.ends_with("\"main\"\n"), "{text}");
        let t: toml::Table = text.parse().unwrap();
        assert!(t["docs"].as_table().unwrap().get("dirs").is_none());
        // dirs が無くても読め、自動判定が続く
        let cfg = Config::load(&ov(&repo.clone)).unwrap();
        assert_eq!(cfg.docs_dir_source, "default");
        repo.commit_files(&[("Documents/a.md", "# a\n")], "docs");
        let cfg = Config::load(&ov(&repo.clone)).unwrap();
        assert_eq!(cfg.docs_dir, "Documents");
        assert_eq!(
            render(&r).lines().nth(4),
            Some("    文書フォルダ: 見つからないので既定（設定には書かず、自動で探します）")
        );
    }

    #[test]
    fn gitignore_addition_ignores_bom() {
        let l = LOCAL_CONFIG_FILE;
        assert_eq!(gitignore_addition(Some(&format!("\u{feff}{l}\n"))), None);
        assert_eq!(
            gitignore_addition(Some("\u{feff}target/\n")),
            Some(format!("{l}\n"))
        );
        assert_eq!(gitignore_addition(Some("\u{feff}")), Some(format!("{l}\n")));
    }

    #[test]
    fn ensure_gitignore_leaves_non_utf8_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join(GITIGNORE_FILE);
        // BOM（FF FE）付きの UTF-16LE
        let mut bytes: Vec<u8> = vec![0xff, 0xfe];
        bytes.extend("target/\n".encode_utf16().flat_map(|u| u.to_le_bytes()));
        std::fs::write(&p, &bytes).unwrap();
        assert_eq!(
            ensure_gitignore(tmp.path()).unwrap(),
            GitignoreOutcome::NotUtf8
        );
        assert_eq!(std::fs::read(&p).unwrap(), bytes);
        let out = render(&sample_report(
            ConfigOutcome::AlreadyExists,
            GitignoreOutcome::NotUtf8,
        ));
        assert!(out.contains("UTF-8 として読めません"), "{out}");
        assert!(!out.contains("コミットしてください"), "{out}");
    }

    #[test]
    fn reports_created_config_when_gitignore_fails() {
        let repo = TestRepo::new();
        // .gitignore がフォルダだと読めない
        std::fs::create_dir(repo.clone.join(GITIGNORE_FILE)).unwrap();
        let e = run(&ov(&repo.clone)).unwrap_err();
        assert!(
            e.message.contains(".docs-plus/config.toml は作りました"),
            "{}",
            e.message
        );
        assert!(repo.clone.join(CONFIG_FILE).exists());
    }

    #[test]
    fn notes_unused_docs_dir_when_config_exists() {
        let repo = TestRepo::new();
        run(&ov(&repo.clone)).unwrap();
        let o = Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: Some("knowledge".into()),
        };
        let r = run(&o).unwrap();
        assert!(r.docs_dir_arg_unused);
        assert!(
            render(&r).contains("--docs-dir は使いませんでした（設定ファイルがすでにあるため）")
        );
        assert!(!run(&ov(&repo.clone)).unwrap().docs_dir_arg_unused);
    }

    #[test]
    fn render_lists_only_changed_files_to_commit() {
        // config.toml は作らず .gitignore だけ足した
        let out = render(&sample_report(
            ConfigOutcome::AlreadyExists,
            GitignoreOutcome::Appended,
        ));
        let line = out
            .lines()
            .find(|l| l.contains("コミットしてください"))
            .unwrap();
        assert!(line.contains(".gitignore"), "{line}");
        assert!(!line.contains("config.toml"), "{line}");
        // config.toml だけ作った
        let d = Detected {
            docs_dir: "documents".into(),
            docs_dir_from: DocsDirFrom::Found,
            public_branch: "main".into(),
            branch_from: BranchFrom::OriginHead,
        };
        let out = render(&sample_report(
            ConfigOutcome::Created(d),
            GitignoreOutcome::AlreadyPresent,
        ));
        let line = out
            .lines()
            .find(|l| l.contains("コミットしてください"))
            .unwrap();
        assert!(line.contains(".docs-plus/config.toml"), "{line}");
        assert!(!line.contains(".gitignore"), "{line}");
    }
}
