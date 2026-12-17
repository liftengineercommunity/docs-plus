//! 設定（OPEN_DECISIONS #5）。git config には置かず、TOML の設定ファイルに持つ。
//!
//! | ファイル | 中身 | git |
//! |---|---|---|
//! | `.docs-plus/config.toml` | チームで共通の値: 文書フォルダ、公開ブランチ | コミットする |
//! | `.docs-plus/config.local.toml` | 人ごとの値: 利用者名、検索の行動の記録を取らない設定 | 管理から外す |
//!
//! 同じ値が複数あるときは、コマンドの引数（`--repo` / `--docs-dir`）→ `config.local.toml` →
//! `config.toml` → 自動で決めた値、の順に優先する。2つのファイルは同じ形で書ける。
//!
//! ```toml
//! # .docs-plus/config.toml
//! [docs]
//! dirs = ["documents"]     # 今は先頭の1つだけを使う。将来は複数のフォルダを読む
//! public_branch = "main"   # 省略すると origin/HEAD が指すブランチ
//!
//! # .docs-plus/config.local.toml
//! [user]
//! name = "moto060314"      # 省略すると git の user.name
//! analytics = false        # 検索の行動の記録を取らない
//! ```

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::git::Git;

/// チームで共通の設定ファイル（コミットする）。
pub const CONFIG_FILE: &str = ".docs-plus/config.toml";
/// 人ごとの設定ファイル（git の管理から外す）。
pub const LOCAL_CONFIG_FILE: &str = ".docs-plus/config.local.toml";
/// 文書フォルダを指定しないときに探す名前（この順）。OPEN_DECISIONS #11
pub const DEFAULT_DOCS_DIRS: [&str; 2] = ["documents", "Documents"];
/// docs+ が使う remote。
pub const REMOTE: &str = "origin";
/// 設定にも origin/HEAD にも無いときの公開ブランチ。
pub const DEFAULT_PUBLIC_BRANCH: &str = "main";

/// コマンドラインからの上書き。
#[derive(Debug, Clone, Default)]
pub struct Overrides {
    /// リポジトリ（省略するとカレントディレクトリを含むリポジトリ）
    pub repo: Option<PathBuf>,
    /// 文書フォルダ（リポジトリのルートからの相対パス）
    pub docs_dir: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    #[serde(default)]
    docs: DocsSection,
    #[serde(default)]
    user: UserSection,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DocsSection {
    dirs: Option<Vec<String>>,
    public_branch: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct UserSection {
    name: Option<String>,
    analytics: Option<bool>,
}

impl FileConfig {
    /// `self`（優先する側）に無い値を `other` から補う。
    fn or(self, other: FileConfig) -> FileConfig {
        FileConfig {
            docs: DocsSection {
                dirs: self.docs.dirs.or(other.docs.dirs),
                public_branch: self.docs.public_branch.or(other.docs.public_branch),
            },
            user: UserSection {
                name: self.user.name.or(other.user.name),
                analytics: self.user.analytics.or(other.user.analytics),
            },
        }
    }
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
    /// 検索の行動を記録するか（`config.local.toml` の `[user] analytics = false` で止める）
    pub analytics: bool,
    /// 読み込んだ設定ファイル（共通・人ごとの順。無いものは入らない）
    pub config_files: Vec<PathBuf>,
}

/// 文書フォルダの値を検証して、前後の空白と `/` を除いた形にする。
/// リポジトリのルートからの相対パスであることに加え、Windows で使えない名前でないこと
/// （`< > : " | ? *`・制御文字を含まない・区切りが予約名でない・区切りが `.` か空白で終わらない）。
/// git for Windows はこうしたフォルダの中の文書を取り出せず、上付き数字の予約名のほかは書き込みも
/// 全部 `invalid path` で失敗する（#70）。設定はチームで共有するので、どの OS でも断る。
///
/// git がどの OS でも index に入れない名前（空の区切り・`.git` とその別名）と、`.` で始まる区切りも
/// 断る（#76）。前者は書き込みが全部 `invalid path` で失敗する。後者は、文書のパスに `.` で始まる
/// フォルダ（`.git`・`.docs-plus` など）を含めない SPEC 5.8 の規則に、文書フォルダもそろえたもの。
/// 範囲は #73 の文書のパスの検証（`paths::validate_writable_doc_path`）と同じ。
pub(crate) fn clean_dir(dir: &str) -> Result<String> {
    let trimmed = dir.trim();
    let d = trimmed.trim_matches('/').to_string();
    // エラーには設定した値と区切りを出すが、表示できない文字は `\u{1b}` のような見える形にする
    let shown = escape_hidden(dir);
    // `C:/docs`・`C:\docs` のようなドライブ名付きの絶対パスと、ドライブそのもの（`C:`）は、`:` を
    // 消せではなく相対パスにするよう伝える（Windows で絶対パスを渡したときの案内。下の文字の検証より
    // 先に、どの OS でも同じに見る）。末尾の `/` を落とす前の値で見る（`C:/` は `C:` になるので、
    // 落とした後では `C:` と見分けられない）。`C:docs` は `a:b` と同じく使えない文字の理由で断る
    let drive_absolute = matches!(
        trimmed.trim_start_matches('/').as_bytes(),
        [l, b':'] | [l, b':', b'/' | b'\\', ..] if l.is_ascii_alphabetic()
    );
    // `:` は Path に頼らず文字で見る。Windows では `a:b` を Path がドライブ名付きと読み、
    // `is_absolute` も偽になるので、下の相対パスの検証を通ってしまう
    if !drive_absolute && let Some(c) = d.chars().find(|c| WINDOWS_INVALID_CHARS.contains(c)) {
        return Err(Error::invalid(format!(
            "文書フォルダに Windows で使えない文字は使えません（`{c}`。< > : \" | ? * を含まない名前にしてください）: {shown}"
        )));
    }
    if drive_absolute
        || d.split('/').any(|seg| seg == ".." || seg == ".")
        || Path::new(&d).is_absolute()
        || d.contains('\\')
    {
        return Err(Error::invalid(format!(
            "文書フォルダはリポジトリのルートからの相対パスにしてください: {shown}"
        )));
    }
    if d.chars().any(char::is_control) {
        return Err(Error::invalid(format!(
            "文書フォルダに制御文字は使えません: {shown}"
        )));
    }
    // 空（リポジトリ全体）は区切りを持たないので、空の区切りとはみなさない
    if !d.is_empty() && d.split('/').any(str::is_empty) {
        return Err(Error::invalid(format!(
            "文書フォルダに `//` のような空のフォルダ名は使えません（`/` を 1 つにしてください）: {shown}"
        )));
    }
    for seg in d.split('/') {
        // `.git`・`.GIT`・`.git.` などの `.git` の別名も、ここで断る
        if seg.starts_with('.') {
            return Err(Error::invalid(format!(
                "文書フォルダに `.` で始まるフォルダ名は使えません（`{seg}`。`.git`・`.docs-plus` のような \
                 `.` で始まるフォルダは文書の置き場所にしないので、名前を変えてください）: {shown}",
                seg = escape_hidden(seg)
            )));
        }
        if is_dot_git_alias(seg) {
            return Err(Error::invalid(format!(
                "文書フォルダに git が `.git` の別名とみなす名前は使えません（`{seg}`。\
                 名前を変えてください）: {shown}",
                seg = escape_hidden(seg)
            )));
        }
        if is_windows_reserved_part(seg) {
            return Err(Error::invalid(format!(
                "文書フォルダに Windows の予約名は使えません（`{seg}`。CON・PRN・AUX・NUL・COM0〜COM9・LPT0〜LPT9・\
                 COM¹〜COM³・LPT¹〜LPT³・CONIN$・CONOUT$ は、大文字小文字や `.` より後ろに関係なく使えないので、名前を変えてください）: {shown}",
                seg = escape_hidden(seg)
            )));
        }
        if seg.ends_with(['.', ' ']) {
            return Err(Error::invalid(format!(
                "文書フォルダに `.` か空白で終わる名前は使えません（`{seg}`。Windows で使えないので、\
                 フォルダ名の最後の `.` と空白を取ってください）: {shown}",
                seg = escape_hidden(seg)
            )));
        }
    }
    Ok(d)
}

/// 表示できない文字（制御文字・文字の向きを変える文字・ゼロ幅の文字・行区切りなど、std の
/// `char::escape_debug` が `\u{..}` にする文字）を見える形にする。共有の設定に書いた ESC などで
/// 読み込んだ人の端末を操作させず、U+202E などで実際と違う値に見せないため、`clean_dir` が
/// エラーに出す値に使う。`"`・`'`・`\` は、`C:\Users\…` を書いたとおりに読めるよう、そのまま出す
/// （そのため、`\u{1b}` と文字で書いた値と ESC を含む値は同じに見える。どちらも断る値なので、
/// 読みやすさを選んだ）
fn escape_hidden(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '"' | '\'' | '\\' => c.to_string(),
            _ => c.escape_debug().to_string(),
        })
        .collect()
}

/// Windows のフォルダ名に使えない文字のうち、`\`（`clean_dir` が相対パスの検証で断る）と
/// 制御文字（別の理由で断る）を除いたもの。
const WINDOWS_INVALID_CHARS: [char; 7] = ['<', '>', ':', '"', '|', '?', '*'];

/// パスの区切り 1 つを、git が `.git` の別名とみなして index に入れないか。`.` で始まる別名
/// （`.GIT`・`.git.` など）は `clean_dir` が `.` で始まる区切りとして断るので、それ以外の次の 2 つ。
/// - `git~1`（NTFS の短縮名。大文字小文字は問わず、後ろに `.` と空白だけが続いてもよい）。
///   `core.protectNTFS` は git 2.24.1 から全 OS で既定オン
/// - HFS+ が無視する文字（[`HFS_IGNORABLE_CHARS`]）を除くと `.git` になる名前（`\u{200C}.git` など。
///   大文字小文字は問わない）。`core.protectHFS` は macOS で既定オン
///
/// 文書のパスに使う判定（#73 が `paths.rs` に足す `is_dot_git_alias`）と同じ中身。#73 はまだ
/// マージされていない別ブランチなので、`paths.rs` に触らずここに置いた。両方がマージされたら 1 つにまとめる。
fn is_dot_git_alias(seg: &str) -> bool {
    let ntfs_short = seg
        .get(..5)
        .is_some_and(|head| head.eq_ignore_ascii_case("git~1"))
        && seg[5..].chars().all(|c| c == '.' || c == ' ');
    let hfs: String = seg
        .chars()
        .filter(|c| !HFS_IGNORABLE_CHARS.contains(c))
        .collect();
    ntfs_short || hfs.eq_ignore_ascii_case(".git")
}

/// HFS+ がファイル名の比較で無視する文字（git の `next_hfs_char` と同じもの）。
/// #73 の `paths::HFS_IGNORABLE_CHARS` と同じ。
const HFS_IGNORABLE_CHARS: [char; 16] = [
    '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}',
    '\u{202e}', '\u{206a}', '\u{206b}', '\u{206c}', '\u{206d}', '\u{206e}', '\u{206f}', '\u{feff}',
];

/// パスの区切り 1 つ（そのまま渡す）が、Windows の予約名か。最初の `.` より前から後ろの空白を
/// 落としたものが `CON`・`PRN`・`AUX`・`NUL`・`COM0`〜`COM9`・`LPT0`〜`LPT9`・`COM¹`〜`COM³`・
/// `LPT¹`〜`LPT³`・`CONIN$`・`CONOUT$` のどれかなら真（大文字小文字は問わない）。
/// Windows は名前の後ろの空白を無視するので、`con ` も `con .x` も `CON` に当たる。
/// 範囲は #69（`paths.rs` の同名の関数）にそろえた。git for Windows（2.55.0.windows.5）が index に
/// 入れるのを拒む名前に、Microsoft の文書が予約名とする `COM0` と、index には入るが checkout で
/// フォルダを作れない上付き数字（¹²³）を足したもの。
fn is_windows_reserved_part(part: &str) -> bool {
    let base = part.split('.').next().unwrap_or_default();
    // ¹ ² ³ は UTF-8 で C2 B9・C2 B2・C2 B3
    matches!(
        base.trim_end_matches(' ').to_ascii_uppercase().as_bytes(),
        b"CON"
            | b"PRN"
            | b"AUX"
            | b"NUL"
            | b"CONIN$"
            | b"CONOUT$"
            | [b'C', b'O', b'M', b'0'..=b'9']
            | [b'L', b'P', b'T', b'0'..=b'9']
            | [b'C', b'O', b'M', 0xC2, 0xB9 | 0xB2 | 0xB3]
            | [b'L', b'P', b'T', 0xC2, 0xB9 | 0xB2 | 0xB3]
    )
}

/// origin/HEAD が指すブランチ（`origin/` を除いた名前）。無ければ None。
/// 設定ファイルに `public_branch` が無いときの自動判定（`Config::load` と init が使う）。
pub(crate) fn origin_head_branch(git: &Git) -> Option<String> {
    git.text(&[
        "symbolic-ref",
        "--short",
        &format!("refs/remotes/{REMOTE}/HEAD"),
    ])
    .ok()
    .and_then(|s| s.strip_prefix(&format!("{REMOTE}/")).map(str::to_string))
}

/// 公開ブランチを決める: 設定ファイルの値（前後の空白を除き、空なら無いものとする）→ origin/HEAD → main。
/// `Config::load` と init が使う。
pub(crate) fn resolve_public_branch(git: &Git, configured: Option<&str>) -> String {
    configured
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(str::to_string)
        .or_else(|| origin_head_branch(git))
        .unwrap_or_else(|| DEFAULT_PUBLIC_BRANCH.to_string())
}

/// `config.toml`（チームで共通の設定だけ。`config.local.toml` は見ない）に書いた `public_branch`。
/// ファイルが無い・値が無ければ None。読めなければエラー。
pub(crate) fn shared_public_branch(git: &Git) -> Result<Option<String>> {
    Ok(read_file_config(&git.root().join(CONFIG_FILE))?.and_then(|f| f.docs.public_branch))
}

/// ローカルの公開ブランチの直下（無ければ作業ツリー）から `documents/` か `Documents/` を探す。
/// 設定ファイルに `dirs` が無いときの自動判定（`Config::load` と init が使う）。
pub(crate) fn detect_docs_dir(git: &Git, public_branch: &str) -> Option<String> {
    let names: Vec<String> = match git.resolve_commit(&format!("refs/heads/{public_branch}")) {
        Some(oid) => git.top_level_names(&oid).ok()?,
        None => std::fs::read_dir(git.root())
            .ok()?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect(),
    };
    DEFAULT_DOCS_DIRS
        .iter()
        .find(|d| names.iter().any(|n| n == *d))
        .map(|d| d.to_string())
}

fn read_file_config(path: &Path) -> Result<Option<FileConfig>> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        // UTF-8 でない（UTF-16 で保存したなど）のは、TOML の構文エラーと同じく利用者が直せる誤り。
        // 権限が無いなど、中身と関係ない失敗だけを Internal にする。
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            return Err(Error::invalid(format!(
                "{} を読めません（UTF-8 で保存してください）: {e}",
                path.display()
            )));
        }
        Err(e) => {
            return Err(Error::internal(format!(
                "{} を読めません: {e}",
                path.display()
            )));
        }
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
        let mut config_files = Vec::new();
        let mut read = |name: &str| -> Result<FileConfig> {
            let path = git.root().join(name);
            Ok(match read_file_config(&path)? {
                Some(f) => {
                    config_files.push(path);
                    f
                }
                None => FileConfig::default(),
            })
        };
        let shared = read(CONFIG_FILE)?;
        let local = read(LOCAL_CONFIG_FILE)?;
        // 人ごとの設定に `dirs` があればそちらを使う（`or` と同じ順）。断るときはどちらのファイルを
        // 直せばよいかを前に付ける。`--docs-dir` を渡しても設定の文書フォルダは全部使うので、ここで断る
        let dirs_file = if local.docs.dirs.is_some() {
            LOCAL_CONFIG_FILE
        } else {
            CONFIG_FILE
        };
        let file = local.or(shared);

        let public_branch = resolve_public_branch(&git, file.docs.public_branch.as_deref());

        let configured: Vec<String> = file
            .docs
            .dirs
            .unwrap_or_default()
            .iter()
            .map(|d| {
                clean_dir(d).map_err(|e| {
                    Error::new(
                        e.code,
                        format!("リポジトリの {dirs_file} の `[docs] dirs`: {}", e.message),
                    )
                })
            })
            .collect::<Result<_>>()?;

        let mut cfg = Self {
            docs_dir: String::new(),
            docs_dirs: configured.clone(),
            docs_dir_source: "default",
            public_branch,
            user: file
                .user
                .name
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .or_else(|| git.config("user.name"))
                .unwrap_or_else(|| "unknown".to_string()),
            analytics: file.user.analytics.unwrap_or(true),
            config_files,
            git,
        };

        (cfg.docs_dir, cfg.docs_dir_source) = match (&o.docs_dir, configured.first()) {
            (Some(d), _) => (clean_dir(d)?, "option"),
            (None, Some(d)) => (d.clone(), "config"),
            (None, None) => match detect_docs_dir(&cfg.git, &cfg.public_branch) {
                Some(d) => (d, "auto"),
                None => (DEFAULT_DOCS_DIRS[0].to_string(), "default"),
            },
        };
        if cfg.docs_dirs.is_empty() {
            cfg.docs_dirs.push(cfg.docs_dir.clone());
        }
        Ok(cfg)
    }

    /// 読み書きの基準のコミット: ローカルの公開ブランチ（`refs/heads/<公開ブランチ>`。OPEN_DECISIONS #20）。
    /// origin が先に進んでいることは status で伝え、`sync` で進める。
    /// 返り値は（ref の名前, コミットの OID）。無ければ None。
    pub fn read_ref(&self) -> Option<(String, String)> {
        let local = self.local_public_ref();
        self.git.resolve_commit(&local).map(|oid| (local, oid))
    }

    /// 画面を開く前に、読み取り対象に文書フォルダがあることを確かめる。
    pub fn ensure_docs_dir(&self) -> Result<()> {
        if self.docs_dir.is_empty() {
            return Ok(());
        }
        let exists = match self.read_ref() {
            Some((_, commit)) => self
                .git
                .text(&["cat-file", "-t", &format!("{commit}:{}", self.docs_dir)])
                .is_ok_and(|kind| kind == "tree"),
            None => self.git.root().join(&self.docs_dir).is_dir(),
        };
        if exists {
            return Ok(());
        }
        Err(Error::invalid(format!(
            "文書フォルダ「{}」が見つかりません。対象のリポジトリや設定を確認してください。",
            self.docs_dir
        )))
    }

    /// ローカルの公開ブランチの ref（`refs/heads/<公開ブランチ>`）。
    pub fn local_public_ref(&self) -> String {
        format!("refs/heads/{}", self.public_branch)
    }

    /// origin の公開ブランチの ref（`refs/remotes/origin/<公開ブランチ>`）。
    pub fn origin_public_ref(&self) -> String {
        format!("refs/remotes/{REMOTE}/{}", self.public_branch)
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
        assert_eq!(cfg.read_ref().unwrap().0, "refs/heads/main");
        assert_eq!(cfg.repo_path("ops/a.md"), "Documents/ops/a.md");
        assert_eq!(cfg.doc_id("Documents/ops/a.md"), Some("ops/a.md"));
        assert_eq!(cfg.doc_id("src/a.md"), None);
        assert!(cfg.state_dir().unwrap().ends_with(".git/docs-plus"));
    }

    #[test]
    fn config_files_and_overrides() {
        let repo = TestRepo::new();
        repo.commit_files(
            &[(
                CONFIG_FILE,
                "[docs]\ndirs = [\"knowledge/\"]\npublic_branch = \"main\"\n[user]\nname = \"shared\"\n",
            )],
            "config",
        );
        // git config はもう読まない
        git(
            &repo.clone,
            &["config", "docs-plus.user", "from-git-config"],
        );
        let cfg = load(&repo, None);
        assert_eq!(cfg.docs_dir, "knowledge");
        assert_eq!(cfg.docs_dir_source, "config");
        assert_eq!(cfg.user, "shared");
        assert!(cfg.analytics);
        assert_eq!(cfg.config_files.len(), 1);

        // 人ごとの値は config.local.toml が config.toml より優先する
        std::fs::write(
            repo.clone.join(LOCAL_CONFIG_FILE),
            "[user]\nname = \"moto060314\"\nanalytics = false\n",
        )
        .unwrap();
        let cfg = load(&repo, None);
        assert_eq!(cfg.user, "moto060314");
        assert!(!cfg.analytics);
        assert_eq!(cfg.docs_dir, "knowledge");
        assert_eq!(cfg.config_files.len(), 2);

        // 引数が最優先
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

    /// 文書フォルダが Windows で使えない名前なら、どの OS でも設定の読み込みで断る（Windows では
    /// 書き込みが git の `invalid path` で失敗し、main を取り出せなくもなる）。
    /// 弾くもの・通すものは、Windows 11・git 2.55.0.windows.5 の `git update-index` が
    /// 拒むか受け付けるかを確かめたもの。上付き数字（`COM¹` など）は index には入るが checkout で
    /// フォルダを作れないこと、`com10` は checkout で取り出せることも確かめた
    #[test]
    fn rejects_windows_invalid_docs_dir() {
        const RESERVED: &str = "Windows の予約名";
        const CHARS: &str = "Windows で使えない文字";
        const ENDS: &str = "`.` か空白で終わる";
        const CONTROL: &str = "制御文字";
        let bad = [
            ("con", RESERVED),
            ("CON", RESERVED),
            ("docs/aux", RESERVED),
            ("Nul.docs", RESERVED),
            ("com0", RESERVED),
            ("COM0", RESERVED),
            ("docs/lpt0", RESERVED),
            ("com0.v2", RESERVED),
            ("a/COM1/b", RESERVED),
            ("lpt0/", RESERVED),
            ("LPT9.x", RESERVED),
            ("con /docs", RESERVED),
            (" prn ", RESERVED),
            ("conin$", RESERVED),
            ("CONOUT$", RESERVED),
            ("docs/Conin$.x", RESERVED),
            // 上付き数字は git の index には入るが、Windows の checkout でフォルダを作れない
            ("COM\u{b9}", RESERVED),
            ("docs/LPT\u{b2}", RESERVED),
            ("com\u{b3}.x", RESERVED),
            ("a:b", CHARS),
            ("docs/C:/x", CHARS),
            ("C:docs", CHARS),
            ("docs/a<b", CHARS),
            ("a>b", CHARS),
            ("a\"b", CHARS),
            ("a|b", CHARS),
            ("a?b", CHARS),
            ("a*b", CHARS),
            ("docs.", ENDS),
            ("docs..", ENDS),
            ("docs /x", ENDS),
            ("a/b./", ENDS),
            ("do\u{1}cs", CONTROL),
            ("do\tcs", CONTROL),
            ("do\u{1b}[2Jcs", CONTROL),
            ("a:b\u{1b}[2J", CHARS),
            ("a:\u{202e}cod", CHARS),
            ("a:b\u{200b}", CHARS),
            ("a:b\u{2028}c", CHARS),
            ("a:b\u{2060}c\u{e0061}\u{ad}", CHARS),
            ("con.\u{202e}x", RESERVED),
            ("a\u{202e}b./x", ENDS),
        ];
        for (dir, why) in bad {
            // config.toml の dirs（先頭でなくても断る）
            let repo = TestRepo::new();
            let shared = repo.clone.join(CONFIG_FILE);
            std::fs::create_dir_all(shared.parent().unwrap()).unwrap();
            std::fs::write(
                &shared,
                format!(
                    "[docs]\ndirs = [\"documents\", {}]\n",
                    toml::Value::from(dir)
                ),
            )
            .unwrap();
            let e = Config::load(&Overrides {
                repo: Some(repo.clone.clone()),
                docs_dir: None,
            })
            .unwrap_err();
            assert_eq!(e.code, crate::error::Code::InvalidArgument, "{dir:?}: {e}");
            assert!(e.message.contains(why), "{dir:?}: {e}");
            // どのファイルを直せばよいか分かるように、設定ファイルの名前を前に付ける
            assert!(
                e.message
                    .starts_with(&format!("リポジトリの {CONFIG_FILE} の `[docs] dirs`: ")),
                "{dir:?}: {e}"
            );
            // 値と区切りは、制御文字・文字の向きを変える文字・ゼロ幅の文字・行区切りなどの
            // 表示できない文字を見える形にして出す（設定に書いた ESC などで端末を操作させない・
            // 実際と違う値に見せない）
            const HIDDEN: [(char, &str); 9] = [
                ('\u{1}', "\\u{1}"),
                ('\t', "\\t"),
                ('\u{1b}', "\\u{1b}"),
                ('\u{202e}', "\\u{202e}"),
                ('\u{200b}', "\\u{200b}"),
                ('\u{2028}', "\\u{2028}"),
                ('\u{2060}', "\\u{2060}"),
                ('\u{e0061}', "\\u{e0061}"),
                ('\u{ad}', "\\u{ad}"),
            ];
            assert!(
                !e.message.contains(|c| HIDDEN.iter().any(|(h, _)| *h == c)),
                "{dir:?}: {e:?}"
            );
            let shown = HIDDEN
                .iter()
                .fold(dir.to_string(), |s, (h, esc)| s.replace(*h, esc));
            assert!(e.message.ends_with(&format!(": {shown}")), "{dir:?}: {e}");

            // --docs-dir
            let repo = TestRepo::new();
            let e = Config::load(&Overrides {
                repo: Some(repo.clone.clone()),
                docs_dir: Some(dir.into()),
            })
            .unwrap_err();
            assert_eq!(e.code, crate::error::Code::InvalidArgument, "{dir:?}: {e}");
            assert!(e.message.contains(why), "{dir:?}: {e}");
            // 引数の値なので、設定ファイルの名前は付けない
            assert!(e.message.starts_with("文書フォルダ"), "{dir:?}: {e}");
            assert!(e.message.ends_with(&format!(": {shown}")), "{dir:?}: {e}");
        }
        // ドライブ名付きの絶対パスとドライブそのもの（Windows で絶対パスを渡したとき）は、
        // `:` を消せではなく相対パスにするよう伝える。どの OS でも同じ理由で断る
        for dir in [
            "C:/docs",
            "c:/Users/me/repo/documents",
            "C:\\Users\\me\\repo\\documents",
            "C:/",
            "C:\\",
            "/C:/docs",
            "C:",
            "/C:",
        ] {
            let repo = TestRepo::new();
            let e = Config::load(&Overrides {
                repo: Some(repo.clone.clone()),
                docs_dir: Some(dir.into()),
            })
            .unwrap_err();
            assert_eq!(
                e.message,
                format!("文書フォルダはリポジトリのルートからの相対パスにしてください: {dir}"),
                "{dir:?}"
            );
        }
        // 相対パスの理由で断るときも、値の制御文字は見える形にする
        let repo = TestRepo::new();
        let e = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: Some("../\u{1b}[2J".into()),
        })
        .unwrap_err();
        assert_eq!(
            e.message,
            "文書フォルダはリポジトリのルートからの相対パスにしてください: ../\\u{1b}[2J"
        );
        // 近いが git for Windows が受け付け、取り出せる名前は使える
        let repo = TestRepo::new();
        for dir in [
            "documents",
            "console",
            "com",
            "COM10",
            "com\u{b9}0",
            "lpt10",
            "con_",
            "docs/con-x",
            "a.con",
            "docs/ con",
            "conin",
            "conin$x",
            "a$b",
            "docs/a.b",
            "docs/ a",
            "a#b",
        ] {
            assert_eq!(load(&repo, Some(dir)).docs_dir, dir);
        }
    }

    /// 文書フォルダが git の拒む名前（空の区切り・`.git` とその別名）か `.` で始まるフォルダなら、
    /// 設定の読み込みで断る（#76。git の拒む名前では書き込みが全部 `invalid path` で失敗する）。
    /// 弾くもの・通すものは、Windows 11・git 2.55.0.windows.5 の `git update-index` が
    /// 拒むか受け付けるかを確かめたもの（HFS+ の別名は `core.protectHFS=true` のとき拒む）
    #[test]
    fn rejects_docs_dir_git_rejects_or_hidden() {
        const EMPTY: &str = "空のフォルダ名";
        const DOT: &str = "`.` で始まるフォルダ名";
        const ALIAS: &str = "`.git` の別名";
        let bad = [
            ("a//b", EMPTY),
            ("docs///x", EMPTY),
            ("a//b/", EMPTY),
            (".git", DOT),
            ("docs/.GIT", DOT),
            (".git.", DOT),
            (".git /x", DOT),
            (".docs-plus", DOT),
            (".docs", DOT),
            ("docs/.hidden", DOT),
            ("git~1", ALIAS),
            ("GIT~1", ALIAS),
            ("docs/git~1", ALIAS),
            ("git~1./x", ALIAS),
            ("git~1 /x", ALIAS),
            ("\u{200c}.git", ALIAS),
            ("docs/\u{feff}.GIT\u{200d}", ALIAS),
        ];
        for (dir, why) in bad {
            let shown = escape_hidden(dir);
            // config.toml の dirs（先頭でなくても断る）
            let repo = TestRepo::new();
            let shared = repo.clone.join(CONFIG_FILE);
            std::fs::create_dir_all(shared.parent().unwrap()).unwrap();
            std::fs::write(
                &shared,
                format!(
                    "[docs]\ndirs = [\"documents\", {}]\n",
                    toml::Value::from(dir)
                ),
            )
            .unwrap();
            let e = Config::load(&Overrides {
                repo: Some(repo.clone.clone()),
                docs_dir: None,
            })
            .unwrap_err();
            assert_eq!(e.code, crate::error::Code::InvalidArgument, "{dir:?}: {e}");
            assert!(e.message.contains(why), "{dir:?}: {e}");
            assert!(
                e.message
                    .starts_with(&format!("リポジトリの {CONFIG_FILE} の `[docs] dirs`: ")),
                "{dir:?}: {e}"
            );
            assert!(e.message.ends_with(&format!(": {shown}")), "{dir:?}: {e}");

            // --docs-dir
            let repo = TestRepo::new();
            let e = Config::load(&Overrides {
                repo: Some(repo.clone.clone()),
                docs_dir: Some(dir.into()),
            })
            .unwrap_err();
            assert_eq!(e.code, crate::error::Code::InvalidArgument, "{dir:?}: {e}");
            assert!(e.message.contains(why), "{dir:?}: {e}");
            assert!(e.message.starts_with("文書フォルダ"), "{dir:?}: {e}");
            assert!(e.message.ends_with(&format!(": {shown}")), "{dir:?}: {e}");
        }
        // 表示できない文字は、区切りの表示でも見える形にする
        let repo = TestRepo::new();
        let e = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: Some("docs/\u{200c}.git".into()),
        })
        .unwrap_err();
        assert!(e.message.contains("`\\u{200c}.git`"), "{e}");
        assert!(!e.message.contains('\u{200c}'), "{e:?}");
        // 近いが git が受け付ける名前は使える。空（前後の `/` だけ）はリポジトリ全体のまま
        let repo = TestRepo::new();
        for dir in [
            "git~2",
            "agit~1",
            "git~1x",
            "git~1.x",
            "gitmod~1",
            "x.git",
            "docs/ .git",
            "docs.d/x",
            "\u{200c}.gitx",
            "\u{200b}git",
            "\u{200c}git~1",
        ] {
            assert_eq!(load(&repo, Some(dir)).docs_dir, dir, "{dir:?}");
        }
        for dir in ["", "/", "//"] {
            assert_eq!(load(&repo, Some(dir)).docs_dir, "", "{dir:?}");
        }
    }

    /// 設定ファイルの文書フォルダで断るときは、どのファイルの値かを前に付ける。人ごとの設定に
    /// 書いた値なら人ごとの設定ファイルの名前を出す。`--docs-dir` を渡しても、設定の文書フォルダは
    /// 全部使うので同じく断る
    #[test]
    fn invalid_configured_docs_dir_names_the_config_file() {
        let repo = TestRepo::new();
        std::fs::create_dir_all(repo.clone.join(".docs-plus")).unwrap();
        std::fs::write(repo.clone.join(CONFIG_FILE), "[docs]\ndirs = [\"aux\"]\n").unwrap();
        for docs_dir in [None, Some("documents".to_string())] {
            let e = Config::load(&Overrides {
                repo: Some(repo.clone.clone()),
                docs_dir,
            })
            .unwrap_err();
            assert_eq!(
                e.message,
                "リポジトリの .docs-plus/config.toml の `[docs] dirs`: 文書フォルダに Windows の予約名は使えません（`aux`。\
                 CON・PRN・AUX・NUL・COM0〜COM9・LPT0〜LPT9・COM¹〜COM³・LPT¹〜LPT³・CONIN$・CONOUT$ は、\
                 大文字小文字や `.` より後ろに関係なく使えないので、名前を変えてください）: aux"
            );
        }
        std::fs::write(
            repo.clone.join(LOCAL_CONFIG_FILE),
            "[docs]\ndirs = [\"docs/con.\u{202e}x\"]\n",
        )
        .unwrap();
        let e = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap_err();
        assert_eq!(
            e.message,
            "リポジトリの .docs-plus/config.local.toml の `[docs] dirs`: 文書フォルダに Windows の予約名は使えません\
             （`con.\\u{202e}x`。CON・PRN・AUX・NUL・COM0〜COM9・LPT0〜LPT9・COM¹〜COM³・LPT¹〜LPT³・\
             CONIN$・CONOUT$ は、大文字小文字や `.` より後ろに関係なく使えないので、名前を変えてください）\
             : docs/con.\\u{202e}x"
        );
    }

    /// 予約名の判定は区切りをそのまま受け取り、`.` より前の後ろの空白も関数の中で落とす
    /// （呼び出し側で切り出さなくても `con ` が `CON` に当たる）
    #[test]
    fn windows_reserved_part_ignores_trailing_spaces_and_extension() {
        for part in [
            "con",
            "con ",
            "con .x",
            "CON.txt",
            "COM0",
            "lpt0 .x",
            "COM\u{b9}",
            "lpt\u{b3}.md",
        ] {
            assert!(is_windows_reserved_part(part), "{part:?}");
        }
        for part in [
            "console",
            " con",
            "com",
            "COM10",
            "lpt10",
            "com\u{b9}0",
            "con_",
        ] {
            assert!(!is_windows_reserved_part(part), "{part:?}");
        }
    }

    #[test]
    fn non_utf8_config_is_invalid_argument_with_file_name() {
        let repo = TestRepo::new();
        // BOM（FF FE）付きの UTF-16LE（UTF-8 としては不正なバイト）
        let mut bytes: Vec<u8> = vec![0xff, 0xfe];
        bytes.extend("[docs]\n".encode_utf16().flat_map(|u| u.to_le_bytes()));
        let shared = repo.clone.join(CONFIG_FILE);
        std::fs::create_dir_all(shared.parent().unwrap()).unwrap();
        std::fs::write(&shared, &bytes).unwrap();
        let e = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap_err();
        assert!(
            e.message.contains("config.toml を読めません"),
            "{}",
            e.message
        );
        assert_eq!(e.code, crate::error::Code::InvalidArgument);

        // config.local.toml も、どちらのファイルかが出る
        let repo = TestRepo::new();
        let local = repo.clone.join(LOCAL_CONFIG_FILE);
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::fs::write(&local, &bytes).unwrap();
        let e = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap_err();
        assert!(
            e.message.contains("config.local.toml を読めません"),
            "{}",
            e.message
        );
        assert_eq!(e.code, crate::error::Code::InvalidArgument);
    }

    #[test]
    fn config_io_error_unrelated_to_content_is_internal() {
        // config.toml の場所にフォルダがあると、中身を読む前に入出力が失敗する
        // （Windows では権限エラー、Unix ではフォルダのエラー。どちらも UTF-8 の誤りではない）
        let repo = TestRepo::new();
        std::fs::create_dir_all(repo.clone.join(CONFIG_FILE)).unwrap();
        let e = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap_err();
        assert!(
            e.message.contains("config.toml を読めません"),
            "{}",
            e.message
        );
        assert_eq!(e.code, crate::error::Code::Internal);
    }
}
