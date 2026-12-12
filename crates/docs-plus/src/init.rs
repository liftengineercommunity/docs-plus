//! `docs+ init`（SPEC 5.9）。導入の最初の一歩: `.docs-plus/config.toml` を作り、
//! `.docs-plus/config.local.toml` を `.gitignore` に足す。
//!
//! - 設定ファイルを作るところは `Config::load` に頼らない（設定ファイルが壊れていても、コミットが無くても動く）。
//!   自動判定は `Config` と同じ判定を使う（文書フォルダは `Config::detect_docs_dir`、公開ブランチは origin/HEAD → main）。
//! - すでにあるものは書き換えない（`config.toml` は作るだけ、`.gitignore` は1行足すだけ）。
//! - 前提（コミット・公開ブランチ・origin・設定ファイル）を確かめ、足りなければ手順を案内する。前提が欠けていてもエラーにしない。
//!   `Config::load` は設定ファイルを作った後の `check_prereqs` の中だけで呼び、失敗しても止めない。
//! - ネットワークに出ない（fetch・push をしない）。状態 DB（`.git/docs-plus/`）も作らない。

use std::path::{Path, PathBuf};

use crate::config::{
    self, CONFIG_FILE, Config, DEFAULT_DOCS_DIRS, LOCAL_CONFIG_FILE, Overrides, REMOTE,
};
use crate::error::{Code, Error, Result};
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
    /// 見つからないので既定（`DEFAULT_DOCS_DIRS[0]` = documents）。
    /// `config.toml` には `dirs` を書かず（コメントアウト）、`Config::load` の自動判定に任せる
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
    /// `.gitignore` の確認で見つけた問題（`config.toml` が無視される・`config.local.toml` が無視されない）
    pub ignore_warnings: Vec<String>,
    /// 導入の前提の確認（SPEC 5.9 の ①②）
    pub prereqs: Prereqs,
}

/// 前提の確認（SPEC 5.9 の ①②）で分かったこと。git を呼んで集め、表示は `prereq_lines` で作る。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prereqs {
    /// 確かめに使った公開ブランチ（設定を読めればその値、読めなければ自動判定の値）
    pub public_branch: String,
    /// どこかの ref にコミットが1つ以上ある
    pub has_commits: bool,
    /// ローカルの公開ブランチ（`refs/heads/<公開ブランチ>`）がある。読み書きの基準（OPEN_DECISIONS #20）
    pub local_public: bool,
    /// origin の公開ブランチ（`refs/remotes/origin/<公開ブランチ>`）がある（直近の fetch の時点）
    pub origin_public: bool,
    /// remote の origin がある
    pub has_origin: bool,
    /// 設定ファイルを読めなかった理由（`Config::load` のエラーの文）。読めたら None
    pub config_error: Option<String>,
}

impl Prereqs {
    /// 確かめられる前提がすべて済んでいるか（コミット・ローカルの公開ブランチ・origin・設定ファイル）。
    pub fn ok(&self) -> bool {
        self.has_commits && self.local_public && self.has_origin && self.config_error.is_none()
    }
}

/// init を実行する。エラーになるのは、リポジトリの外・`--docs-dir` が不正・ファイルを読み書きできないときだけ。
pub fn run(o: &Overrides) -> Result<InitReport> {
    let start = match &o.repo {
        Some(p) => p.clone(),
        None => std::env::current_dir()?,
    };
    let git = Git::discover(&start).map_err(|e| {
        if e.code == Code::InvalidArgument {
            Error::invalid(format!("{}\n{NOT_A_REPO_HINT}", e.message))
        } else {
            e
        }
    })?;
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
    let prereqs = check_prereqs(&git, o);
    Ok(InitReport {
        root,
        config,
        gitignore,
        docs_dir_arg_unused,
        ignore_warnings,
        prereqs,
    })
}

/// 前提を確かめる。`Config::load` が失敗しても止めず、理由を持って自動判定の公開ブランチで続ける。
/// 設定ファイルを作った後に呼ぶ（作ったばかりの `config.toml` も含めて、docs+ が実際に使う値で確かめる）。
fn check_prereqs(git: &Git, o: &Overrides) -> Prereqs {
    let (cfg, config_error) = match Config::load(o) {
        Ok(cfg) => (cfg, None),
        Err(e) => (
            probe_config(git, &detect_public_branch(git).0),
            Some(e.message),
        ),
    };
    Prereqs {
        public_branch: cfg.public_branch.clone(),
        has_commits: has_commits(git),
        local_public: cfg.read_ref().is_some(),
        origin_public: git.resolve_commit(&cfg.origin_public_ref()).is_some(),
        has_origin: git.remote_url(REMOTE).is_some(),
        config_error,
    }
}

/// どこかの ref にコミットが1つ以上あるか（`git rev-list -n 1 --all`。無ければ空を返す）。
fn has_commits(git: &Git) -> bool {
    git.text(&["rev-list", "-n", "1", "--all"])
        .is_ok_and(|s| !s.is_empty())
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
    format!(
        "# docs+ の設定（チームで共通。コミットする）。docs-plus init が作りました\n\
         # 人ごとの設定（利用者名など）は .docs-plus/config.local.toml に書きます（コミットしない）\n\
         \n\
         [docs]\n\
         # 文書フォルダ（リポジトリのルートからの相対パス）\n\
         {dirs}\
         # 公開ブランチ（正本として読むブランチ）\n\
         public_branch = {}\n",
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
    // 先頭の BOM は行の一部ではない
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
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

/// `git check-ignore -q` の結果。無視される = Some(true)、されない = Some(false)、分からない = None。
fn is_ignored(root: &Path, rel: &str) -> Option<bool> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["check-ignore", "-q", "--", rel])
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
    if is_ignored(root, LOCAL_CONFIG_FILE) == Some(false) {
        w.push(format!(
            "{LOCAL_CONFIG_FILE} が git に無視されません（後ろの行の否定などが原因かもしれません）。人ごとの設定を誤ってコミットしないよう、.gitignore を確かめてください"
        ));
    }
    w
}

/// 結果を表示用の文字列にする（節ごとの行を空行でつなぐ。最後は改行で終わる）。
pub fn render(r: &InitReport) -> String {
    let sections: Vec<Vec<String>> = vec![
        vec![format!("docs+ init: {}", r.root.display())],
        files_lines(r),
        prereq_lines(&r.prereqs),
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
        BranchFrom::Default => "origin/HEAD が無いので既定",
    };
    format!("{}（{from}）", d.public_branch)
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
        lines.push(format!("  注意: {w}"));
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

/// git のリポジトリの外で実行されたときに、エラーの文に足す始め方。
const NOT_A_REPO_HINT: &str = "docs+ はコードのリポジトリの中に置きます。新しく始めるなら git init -b main（または GitHub でリポジトリを作って git clone）してから、もう一度 docs-plus init を実行してください";

/// 手順の字下げ（項目より深く）。
const STEP: &str = "       ";

/// 「前提の確認」の節の行。上から順に実行すれば済む並び（コミット → 公開ブランチ → origin → 設定ファイル）にする。
fn prereq_lines(p: &Prereqs) -> Vec<String> {
    let b = &p.public_branch;
    let mut l = vec!["前提の確認:".to_string()];
    let step = |l: &mut Vec<String>, depth: usize, text: String| {
        l.push(format!("{STEP}{}{text}", "  ".repeat(depth)));
    };

    // コミット
    if p.has_commits {
        l.push("  [済] コミットがあります".to_string());
    } else {
        l.push("  [未] コミットがありません（空のリポジトリ）".to_string());
        step(
            &mut l,
            0,
            "初期コミットを作る手順（README.md なども一緒にコミットしてかまいません）:".into(),
        );
        step(&mut l, 1, format!("git add {GITIGNORE_FILE} {CONFIG_FILE}"));
        step(&mut l, 1, "git commit -m \"docs+ を導入する\"".into());
        step(&mut l, 1, format!("git branch -M {b}"));
        if p.has_origin {
            step(&mut l, 1, format!("git push -u {REMOTE} {b}"));
        }
        step(
            &mut l,
            0,
            format!(
                "初期コミットは「変更は PR を通す」の例外です（SPEC 5.9）。ブランチ保護などで直接 push できないときは、GitHub の画面で README を作って最初のコミットにし、git pull {REMOTE} {b} で取り込んでください"
            ),
        );
    }

    // 公開ブランチ
    if !p.has_commits {
        l.push(format!(
            "  [未] 公開ブランチ {b} はまだありません（初期コミットで作られます）"
        ));
    } else if p.local_public {
        l.push(format!("  [済] 公開ブランチ {b} があります"));
    } else if p.origin_public {
        l.push(format!(
            "  [未] 公開ブランチ {b} がローカルにありません（{REMOTE}/{b} はあります）"
        ));
        step(&mut l, 0, "ローカルに作る手順:".into());
        step(&mut l, 1, "docs-plus sync".into());
    } else {
        l.push(format!("  [未] 公開ブランチ {b} がありません"));
        step(&mut l, 0, "作る手順（今のブランチから作る場合）:".into());
        step(&mut l, 1, format!("git branch {b}"));
        if p.has_origin {
            step(&mut l, 1, format!("git push -u {REMOTE} {b}"));
        }
        step(
            &mut l,
            0,
            format!(
                "別のブランチを公開ブランチにするときは、{CONFIG_FILE} の public_branch を書き換えてください"
            ),
        );
    }

    // origin
    if p.has_origin {
        l.push(format!("  [済] {REMOTE} があります"));
    } else {
        l.push(format!(
            "  [未] {REMOTE} がありません（docs+ は remote に {REMOTE} を使います）"
        ));
        step(&mut l, 0, "追加する手順:".into());
        step(
            &mut l,
            1,
            format!("git remote add {REMOTE} <GitHub のリポジトリの URL>"),
        );
        step(&mut l, 1, format!("git push -u {REMOTE} {b}"));
    }

    // 設定ファイル
    match &p.config_error {
        None => l.push("  [済] 設定ファイルを読めます".to_string()),
        Some(e) => {
            // 2行目以降は手順と同じ深さに字下げして続ける
            let mut it = e.lines();
            l.push(format!(
                "  [未] 設定ファイルを読めません: {}",
                it.next().unwrap_or("")
            ));
            for rest in it {
                l.push(format!("{STEP}{rest}"));
            }
            step(
                &mut l,
                0,
                format!(
                    "直すか、消してから docs-plus init をやり直してください。ほかの前提は、自動で決めた公開ブランチ {b} で確かめました"
                ),
            );
        }
    }

    l.push(String::new());
    l.push(if p.ok() {
        "  前提は済んでいます（自分で確かめることは下にあります）".to_string()
    } else {
        "  足りない前提があります。上の手順のあとで docs-plus init をもう一度実行すると、確かめ直せます".to_string()
    });
    l.push(String::new());
    l.push("  自分で確かめること:".to_string());
    l.push("    - git の認証が済んでいて、origin に push できること（docs+ は資格情報を持たず、git の設定をそのまま使います）".to_string());
    l.push("    - レビュー担当者（リーダー）が決まっていること".to_string());
    l.push(String::new());
    l.push("  ブランチ保護について:".to_string());
    l.push(format!("    - 検索の行動の記録は、.docs-plus/analytics/ の変更を公開ブランチ {b} に直接 push します（「変更は PR を通す」の例外。SPEC 5.10）"));
    l.push(format!("    - ブランチ保護で {b} への push を PR 必須にしているときは、.docs-plus/analytics/ への push を許す設定が要ります。記録を止める人は {LOCAL_CONFIG_FILE} に [user] analytics = false と書きます"));
    l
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
            docs_dir_arg_unused: false,
            ignore_warnings: Vec::new(),
            prereqs: ok_prereqs(),
        }
    }

    /// 前提がすべて済んだ値。
    fn ok_prereqs() -> Prereqs {
        Prereqs {
            public_branch: "main".into(),
            has_commits: true,
            local_public: true,
            origin_public: true,
            has_origin: true,
            config_error: None,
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

    #[test]
    fn default_docs_dir_is_not_pinned_in_config() {
        let repo = TestRepo::new();
        let r = run(&ov(&repo.clone)).unwrap();
        assert_eq!(created(&r).docs_dir_from, DocsDirFrom::Default);
        let text = std::fs::read_to_string(repo.clone.join(CONFIG_FILE)).unwrap();
        assert!(text.contains("# dirs = [\"documents\"]"), "{text}");
        assert!(text.contains("自動で探します"), "{text}");
        let t: toml::Table = text.parse().unwrap();
        assert!(t["docs"].as_table().unwrap().get("dirs").is_none());
        // dirs が無くても読め、自動判定が続く
        let cfg = Config::load(&ov(&repo.clone)).unwrap();
        assert_eq!(cfg.docs_dir_source, "default");
        repo.commit_files(&[("Documents/a.md", "# a\n")], "docs");
        let cfg = Config::load(&ov(&repo.clone)).unwrap();
        assert_eq!(cfg.docs_dir, "Documents");
        let out = render(&r);
        assert!(
            out.contains("見つからないので既定（設定には書かず、自動で探します）"),
            "{out}"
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

    fn prereqs_of(repo: &Path) -> Prereqs {
        run(&ov(repo)).unwrap().prereqs
    }

    #[test]
    fn prereqs_in_complete_repo() {
        let repo = TestRepo::new();
        assert_eq!(prereqs_of(&repo.clone), ok_prereqs());
    }

    #[test]
    fn prereqs_in_empty_repo() {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init", "-q", "-b", "main"]);
        assert_eq!(
            prereqs_of(tmp.path()),
            Prereqs {
                public_branch: "main".into(),
                has_commits: false,
                local_public: false,
                origin_public: false,
                has_origin: false,
                config_error: None,
            }
        );
    }

    #[test]
    fn prereqs_survive_broken_config() {
        let repo = TestRepo::new();
        let p = repo.clone.join(CONFIG_FILE);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "[docs]\ndirz = []\n").unwrap();
        let r = run(&ov(&repo.clone)).unwrap();
        assert_eq!(r.config, ConfigOutcome::AlreadyExists);
        let e = r.prereqs.config_error.as_deref().unwrap();
        assert!(e.contains("config.toml"), "{e}");
        assert_eq!(r.prereqs.public_branch, "main");
        assert!(r.prereqs.has_commits);
        assert!(r.prereqs.has_origin);
    }

    #[test]
    fn prereqs_follow_configured_public_branch() {
        let repo = TestRepo::new();
        git(&repo.clone, &["push", "-q", "origin", "HEAD:release"]);
        git(&repo.clone, &["fetch", "-q", "origin"]);
        let p = repo.clone.join(LOCAL_CONFIG_FILE);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "[docs]\npublic_branch = \"release\"\n").unwrap();
        let pr = prereqs_of(&repo.clone);
        assert_eq!(pr.public_branch, "release");
        assert!(!pr.local_public);
        assert!(pr.origin_public);
    }

    fn lines_of(p: &Prereqs) -> String {
        prereq_lines(p).join("\n")
    }

    fn pos(text: &str, needle: &str) -> usize {
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle} が無い:\n{text}"))
    }

    #[test]
    fn all_ok_says_done_and_guides_branch_protection() {
        let t = lines_of(&ok_prereqs());
        assert!(t.contains("前提は済んでいます"), "{t}");
        assert_eq!(t.matches("[済]").count(), 4, "{t}");
        assert!(!t.contains("[未]"), "{t}");
        for want in [
            "自分で確かめること",
            "レビュー担当者",
            "ブランチ保護",
            ".docs-plus/analytics/",
        ] {
            assert!(t.contains(want), "{want} が無い:\n{t}");
        }
    }

    #[test]
    fn empty_repo_without_origin_lists_steps_in_runnable_order() {
        let t = lines_of(&Prereqs {
            has_commits: false,
            local_public: false,
            origin_public: false,
            has_origin: false,
            ..ok_prereqs()
        });
        for want in [
            "コミットがありません",
            "はまだありません（初期コミットで作られます）",
            "origin がありません",
        ] {
            assert!(t.contains(want), "{want} が無い:\n{t}");
        }
        let commit = pos(&t, "git commit");
        let add = pos(&t, "git remote add origin");
        let push = pos(&t, "git push -u origin main");
        assert!(commit < add && add < push, "{t}");
        assert_eq!(t.matches("git push -u origin main").count(), 1, "{t}");
    }

    #[test]
    fn empty_repo_with_origin_pushes_initial_commit() {
        let t = lines_of(&Prereqs {
            has_commits: false,
            local_public: false,
            origin_public: false,
            ..ok_prereqs()
        });
        assert_eq!(t.matches("git push -u origin main").count(), 1, "{t}");
        assert!(pos(&t, "git commit") < pos(&t, "git push -u origin main"));
        assert!(!t.contains("origin がありません"), "{t}");
    }

    #[test]
    fn public_branch_only_on_origin_suggests_sync() {
        let t = lines_of(&Prereqs {
            local_public: false,
            origin_public: true,
            ..ok_prereqs()
        });
        assert!(
            t.contains("ローカルにありません（origin/main はあります）"),
            "{t}"
        );
        assert!(t.contains("docs-plus sync"), "{t}");
    }

    #[test]
    fn missing_public_branch_suggests_branch_or_config_edit() {
        let t = lines_of(&Prereqs {
            local_public: false,
            origin_public: false,
            ..ok_prereqs()
        });
        for want in [
            "公開ブランチ main がありません",
            "git branch main",
            "git push -u origin main",
            "public_branch を書き換えて",
        ] {
            assert!(t.contains(want), "{want} が無い:\n{t}");
        }
        assert_eq!(t.matches("git push -u origin main").count(), 1, "{t}");
    }

    #[test]
    fn config_error_is_shown_and_indented() {
        let t = lines_of(&Prereqs {
            config_error: Some("X を読めません: line1\nline2".into()),
            ..ok_prereqs()
        });
        assert!(
            t.contains("設定ファイルを読めません: X を読めません: line1"),
            "{t}"
        );
        let l2 = t.lines().find(|l| l.contains("line2")).unwrap();
        assert!(l2.starts_with(' '), "{t}");
        assert!(t.contains("自動で決めた公開ブランチ main"), "{t}");
    }

    #[test]
    fn missing_prereq_is_not_done() {
        let t = lines_of(&Prereqs {
            has_origin: false,
            ..ok_prereqs()
        });
        assert!(t.contains("足りない前提があります"), "{t}");
        assert!(!t.contains("前提は済んでいます"), "{t}");
    }
}
