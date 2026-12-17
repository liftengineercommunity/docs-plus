//! git CLI の呼び出し（SPEC 5.7: 認証は利用者の既存の git 設定に任せ、docs+ は資格情報を持たない）。
//!
//! 読むときは作業ツリーではなく git オブジェクト（`ls-tree` と `cat-file`）から読む（SPEC 5.2）。
//! 書くときも作業ツリーと今いるブランチには触らず、配管コマンド（`hash-object`・一時 index・
//! `commit-tree`・`update-ref`）だけでコミットを作る（OPEN_DECISIONS #12）。

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::{Code, Error, Result};

/// `ls-tree` の1行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub mode: String,
    pub oid: String,
    /// リポジトリのルートからのパス
    pub path: String,
}

impl TreeEntry {
    /// 通常のファイル（シンボリックリンクやサブモジュールではない）か。
    pub fn is_file(&self) -> bool {
        self.mode == "100644" || self.mode == "100755"
    }
}

/// 1つのリポジトリに対する git の操作。
#[derive(Debug, Clone)]
pub struct Git {
    root: PathBuf,
}

fn git_error(args: &[&str], stderr: &[u8]) -> Error {
    let msg = String::from_utf8_lossy(stderr).trim().to_string();
    Error::new(
        Code::Git,
        format!("git {} に失敗しました: {msg}", args.first().unwrap_or(&"")),
    )
}

/// git の出力（複数行のことがある）を、空行を除いて 1 行につなげる。
fn one_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// git が sh 向けに引用したパス（`'C:/My Repo'`・`'it'\''s'`）を元に戻す。
/// 引用が要らないパスは git がそのまま出すので、`'` で始まらなければそのまま返す。形が崩れていれば None。
fn sq_dequote(s: &str) -> Option<String> {
    if !s.starts_with('\'') {
        return Some(s.to_string());
    }
    let mut out = String::new();
    let mut rest = s;
    loop {
        rest = rest.strip_prefix('\'')?;
        let end = rest.find('\'')?;
        out.push_str(&rest[..end]);
        rest = &rest[end + 1..];
        if rest.is_empty() {
            return Some(out);
        }
        // 引用の外の `\'` や `\!`（git は `'` と `!` をこう書く）
        let mut chars = rest.strip_prefix('\\')?.chars();
        out.push(chars.next()?);
        rest = chars.as_str();
    }
}

/// dubious ownership のときに git が案内する `safe.directory` の値（リポジトリのルート）を取り出す。
/// git の案内の行は `git config --global --add safe.directory <パス>`（パスは必要なら sh 向けに引用される）。
/// 見つからない・形が崩れていれば None。
fn safe_directory_from(stderr: &str) -> Option<String> {
    const MARK: &str = "--add safe.directory ";
    stderr.lines().find_map(|l| {
        let (_, path) = l.split_once(MARK)?;
        sq_dequote(path.trim()).filter(|p| !p.is_empty())
    })
}

/// `git rev-parse --show-toplevel` が失敗したときのエラー。git の理由（stderr）で分ける。
/// stderr は `LC_ALL=C` で英語にそろえたものを渡す（判定が利用者の言語設定に左右されないように）。
///
/// - リポジトリの外（`not a git repository (or any ...)`）: `InvalidArgument`。`--repo` で直せる
/// - 所有者違い（`detected dubious ownership`・古い git の `unsafe repository`）: `Git`。`safe.directory` の追加を案内する
/// - それ以外（壊れた `.git` など）: `Git`。git の理由を 1 行にして伝える
fn discover_error(start: &Path, stderr: &[u8], exit_code: Option<i32>) -> Error {
    let stderr = String::from_utf8_lossy(stderr);
    // git 2.36 より前（2.35.2 や、修正を取り込んだ古い版）は `unsafe repository ('...' is owned by someone else)`
    if stderr.contains("detected dubious ownership") || stderr.contains("unsafe repository (") {
        // 所有者を確かめるのは git が見つけたリポジトリのルート（`.git`）で、start（`--repo` やサブフォルダ）ではない。
        // 案内からルートが取れたときだけ、そのルートを主語にする
        let (subject, command) = match safe_directory_from(&stderr) {
            // `"…"` で囲んで出す。git の引用（`'…'`）をそのまま出すと、`'\''` を読めない PowerShell・cmd で動かない。
            // スペースを含むパスは 1 つの引数として渡る。ただし `$`・`` ` ``・`!`・`%` を含むパスは、貼り付けたシェルが
            // 展開することがある（例: 対話モードの Git Bash は `"…"` の中の `!` を history 展開する）。まれなので対応しない。
            // macOS・Linux では `"` や `\` もパスに入りうるが、この案内は主に Windows 向け
            Some(path) => (
                format!("{path} はフォルダの所有者が今のユーザーと違う"),
                format!("git config --global --add safe.directory \"{path}\""),
            ),
            None => (
                format!(
                    "{} を含むリポジトリのルートのフォルダは、所有者が今のユーザーと違う",
                    start.display()
                ),
                format!(
                    "git config --global --add safe.directory \"<リポジトリのルートのパス>\"（git の出力: {}）",
                    one_line(&stderr)
                ),
            ),
        };
        return Error::new(
            Code::Git,
            format!(
                "git がリポジトリを開きません: {subject}ため、git が安全のために拒否しました（dubious ownership）。信頼できるリポジトリなら、次を実行してからやり直してください: {command}"
            ),
        );
    }
    if stderr
        .to_ascii_lowercase()
        .contains("not a git repository (or any")
    {
        return Error::invalid(format!(
            "git のリポジトリではありません: {}（--repo でリポジトリを指定してください）",
            start.display()
        ));
    }
    let reason = one_line(&stderr);
    let reason = if reason.is_empty() {
        let status = exit_code.map_or("シグナルで終了".to_string(), |c| {
            format!("終了コード {c}")
        });
        format!("git rev-parse が失敗しました（{status}。理由は出力されませんでした）")
    } else {
        reason
    };
    Error::new(
        Code::Git,
        format!(
            "git のリポジトリを開けません: {}: {reason}",
            start.display()
        ),
    )
}

impl Git {
    /// `start` を含むリポジトリを開く（`git rev-parse --show-toplevel`）。
    /// 開けなければ、理由ごとに直し方が分かるエラーにする（`discover_error`）。
    pub fn discover(start: &Path) -> Result<Self> {
        // 無い・ファイルのときは、git を呼ぶ前に言い分ける。それ以外の読めない理由（権限など）は git に任せる
        match std::fs::metadata(start) {
            Ok(m) if !m.is_dir() => {
                return Err(Error::invalid(format!(
                    "フォルダではありません: {}（--repo でリポジトリの中のフォルダを指定してください）",
                    start.display()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::invalid(format!(
                    "フォルダが見つかりません: {}（--repo でリポジトリの中のフォルダを指定してください）",
                    start.display()
                )));
            }
            _ => {}
        }
        let out = Command::new("git")
            .arg("-C")
            .arg(start)
            .args(["rev-parse", "--show-toplevel"])
            // 失敗の理由を英語のメッセージで判定する（`command()` と同じ）
            .env("LC_ALL", "C")
            .output()
            .map_err(|e| Error::new(Code::Git, format!("git を実行できません: {e}")))?;
        if !out.status.success() {
            return Err(discover_error(start, &out.stderr, out.status.code()));
        }
        let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(Self {
            root: PathBuf::from(root),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn command(&self) -> Command {
        let mut c = Command::new("git");
        c.arg("-C").arg(&self.root);
        // 認証の入力待ちで固まらないようにする（MCP は stdio を使うので、プロンプトに答えられない）
        c.env("GIT_TERMINAL_PROMPT", "0");
        c.env("LC_ALL", "C");
        c
    }

    /// git を実行し、失敗したらエラーにする。
    pub(crate) fn run_with(
        &self,
        args: &[&str],
        stdin: Option<&[u8]>,
        envs: &[(&str, &OsStr)],
    ) -> Result<Vec<u8>> {
        let mut c = self.command();
        c.args(args);
        for (k, v) in envs {
            c.env(k, v);
        }
        c.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = c
            .spawn()
            .map_err(|e| Error::new(Code::Git, format!("git を実行できません: {e}")))?;
        if let Some(input) = stdin {
            let mut pipe = child.stdin.take().expect("stdin を piped にした");
            // 大きな入力でも詰まらないよう、書き込みは別スレッドで行う
            let input = input.to_vec();
            let writer = std::thread::spawn(move || pipe.write_all(&input));
            let out = child.wait_with_output()?;
            writer
                .join()
                .map_err(|_| Error::internal("git への入力に失敗しました"))??;
            if !out.status.success() {
                return Err(git_error(args, &out.stderr));
            }
            return Ok(out.stdout);
        }
        let out = child.wait_with_output()?;
        if !out.status.success() {
            return Err(git_error(args, &out.stderr));
        }
        Ok(out.stdout)
    }

    pub(crate) fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        self.run_with(args, None, &[])
    }

    /// 出力を文字列にして、前後の空白を除く。
    pub(crate) fn text(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.run(args)?).trim().to_string())
    }

    /// コミットの OID。無ければ None。
    pub fn resolve_commit(&self, rev: &str) -> Option<String> {
        self.text(&[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ])
        .ok()
        .filter(|s| !s.is_empty())
    }

    /// git config の値。無ければ None。
    pub fn config(&self, key: &str) -> Option<String> {
        self.text(&["config", "--get", key])
            .ok()
            .filter(|s| !s.is_empty())
    }

    /// `.git` の場所（worktree から呼んでも本体の `.git` を返す）。状態 DB はここに置く。
    pub fn common_dir(&self) -> Result<PathBuf> {
        let p = PathBuf::from(self.text(&["rev-parse", "--git-common-dir"])?);
        Ok(if p.is_absolute() {
            p
        } else {
            self.root.join(p)
        })
    }

    /// コミットの、`dir` 以下のファイル一覧（`dir` が空ならすべて）。
    pub fn ls_tree(&self, commit: &str, dir: &str) -> Result<Vec<TreeEntry>> {
        let mut args = vec!["ls-tree", "-r", "-z", "--full-tree", commit];
        if !dir.is_empty() {
            args.extend(["--", dir]);
        }
        let out = self.run(&args)?;
        let mut entries = Vec::new();
        for rec in out.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let rec = String::from_utf8_lossy(rec);
            let Some((meta, path)) = rec.split_once('\t') else {
                continue;
            };
            let mut it = meta.split(' ');
            let (Some(mode), Some(_kind), Some(oid)) = (it.next(), it.next(), it.next()) else {
                continue;
            };
            entries.push(TreeEntry {
                mode: mode.to_string(),
                oid: oid.to_string(),
                path: path.to_string(),
            });
        }
        Ok(entries)
    }

    /// コミットの直下にある名前（フォルダとファイル）。
    pub fn top_level_names(&self, commit: &str) -> Result<Vec<String>> {
        let out = self.run(&["ls-tree", "-z", "--name-only", commit])?;
        Ok(out
            .split(|b| *b == 0)
            .filter(|r| !r.is_empty())
            .map(|r| String::from_utf8_lossy(r).into_owned())
            .collect())
    }

    /// blob をまとめて読む（`cat-file --batch`）。無い OID は結果に入らない。
    pub fn read_blobs(&self, oids: &[String]) -> Result<HashMap<String, Vec<u8>>> {
        let mut out = HashMap::new();
        if oids.is_empty() {
            return Ok(out);
        }
        let mut child = self
            .command()
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Error::new(Code::Git, format!("git を実行できません: {e}")))?;
        let mut stdin = child.stdin.take().expect("stdin を piped にした");
        let input: String = oids.iter().map(|o| format!("{o}\n")).collect();
        let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
        let mut buf = Vec::new();
        child
            .stdout
            .take()
            .expect("stdout を piped にした")
            .read_to_end(&mut buf)?;
        let status = child.wait()?;
        writer
            .join()
            .map_err(|_| Error::internal("git への入力に失敗しました"))??;
        if !status.success() {
            return Err(Error::new(Code::Git, "git cat-file に失敗しました"));
        }
        let mut pos = 0;
        while pos < buf.len() {
            let Some(nl) = buf[pos..].iter().position(|b| *b == b'\n') else {
                break;
            };
            let header = String::from_utf8_lossy(&buf[pos..pos + nl]).into_owned();
            pos += nl + 1;
            let parts: Vec<&str> = header.split(' ').collect();
            if parts.len() != 3 {
                // "<oid> missing" など
                continue;
            }
            let size: usize = parts[2]
                .parse()
                .map_err(|_| Error::internal(format!("cat-file の出力を読めません: {header}")))?;
            let end = (pos + size).min(buf.len());
            out.insert(parts[0].to_string(), buf[pos..end].to_vec());
            pos = end + 1; // 内容の後の改行
        }
        Ok(out)
    }

    /// コミットの中のファイルの blob OID。無ければ None。
    pub fn blob_oid(&self, commit: &str, path: &str) -> Option<String> {
        let entries = self.ls_tree(commit, path).ok()?;
        entries
            .into_iter()
            .find(|e| e.path == path && e.is_file())
            .map(|e| e.oid)
    }

    /// コミットの中のファイルの内容。無ければ None。
    pub fn read_file(&self, commit: &str, path: &str) -> Option<Vec<u8>> {
        let oid = self.blob_oid(commit, path)?;
        self.read_blobs(std::slice::from_ref(&oid))
            .ok()?
            .remove(&oid)
    }

    /// `dir` 以下の各ファイルの最終コミット日時（UNIX 秒）。`git log` 1回でまとめて取る（OPEN_DECISIONS #16）。
    pub fn last_commit_times(&self, commit: &str, dir: &str) -> Result<HashMap<String, i64>> {
        let mut args = vec!["log", "--format=%x01%ct", "--name-only", "-z", commit];
        if !dir.is_empty() {
            args.extend(["--", dir]);
        }
        let out = self.run(&args)?;
        let mut times = HashMap::new();
        let mut current: Option<i64> = None;
        for tok in out.split(|b| *b == 0) {
            let tok = String::from_utf8_lossy(tok);
            if let Some(t) = tok.strip_prefix('\u{1}') {
                current = t.trim().parse().ok();
                continue;
            }
            let name = tok.trim_start_matches('\n');
            if let (false, Some(t)) = (name.is_empty(), current) {
                // log は新しい順なので、最初に出たものが最終コミット
                times.entry(name.to_string()).or_insert(t);
            }
        }
        Ok(times)
    }

    /// 内容の blob OID（`write` が true なら、オブジェクトとして保存もする）。
    ///
    /// `--path` を付けないので `.gitattributes` の改行の変換はかからず、渡した内容がそのまま blob になる。
    /// 呼び出しごとに OID が食い違わないよう、ここでは変換しない（文書の改行は `frontmatter::compose` でそろえる）。
    pub fn hash_object(&self, content: &[u8], write: bool) -> Result<String> {
        let args: &[&str] = if write {
            &["hash-object", "-w", "--stdin"]
        } else {
            &["hash-object", "--stdin"]
        };
        Ok(
            String::from_utf8_lossy(&self.run_with(args, Some(content), &[])?)
                .trim()
                .to_string(),
        )
    }

    /// (名前, blob の OID) の並びから、トップレベルだけのツリーを作る（`mktree -z`）。
    /// 作業ツリーにも index にも触らない。戻り値はツリーの OID。
    pub fn mktree_blobs(&self, files: &[(&str, &str)]) -> Result<String> {
        let mut input = Vec::new();
        for (name, blob) in files {
            if name.contains(['/', '\0', '\n']) {
                return Err(Error::invalid(format!(
                    "ツリーに入れられない名前です: {name:?}"
                )));
            }
            input.extend_from_slice(format!("100644 blob {blob}\t{name}").as_bytes());
            input.push(0);
        }
        let out = self.run_with(&["mktree", "-z"], Some(&input), &[])?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    /// ツリーからコミットを作る（`commit-tree`）。HEAD も ref も動かさない。
    /// `local_only` なら作者・コミッターを固定の `docs+ <docs-plus@localhost>` にする
    /// （利用者の git 設定に依存しない）。署名はしない。
    pub fn commit_tree(
        &self,
        tree: &str,
        parents: &[&str],
        message: &str,
        local_only: bool,
    ) -> Result<String> {
        let mut args: Vec<&str> = vec!["commit-tree", tree, "--no-gpg-sign"];
        for p in parents {
            args.push("-p");
            args.push(p);
        }
        args.push("-m");
        args.push(message);
        let fixed: [(&str, &OsStr); 4] = [
            ("GIT_AUTHOR_NAME", OsStr::new("docs+")),
            ("GIT_AUTHOR_EMAIL", OsStr::new("docs-plus@localhost")),
            ("GIT_COMMITTER_NAME", OsStr::new("docs+")),
            ("GIT_COMMITTER_EMAIL", OsStr::new("docs-plus@localhost")),
        ];
        let envs: &[(&str, &OsStr)] = if local_only { &fixed } else { &[] };
        let out = self.run_with(&args, None, envs)?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    /// ref を `new` に更新する（`update-ref`）。`old` が Some なら今の値がそれと一致するときだけ、
    /// None なら「まだ無い」ときだけ成功する（空文字を渡す）。
    pub fn update_ref(&self, name: &str, new: &str, old: Option<&str>, reason: &str) -> Result<()> {
        self.run(&["update-ref", "-m", reason, name, new, old.unwrap_or("")])?;
        Ok(())
    }

    /// `remote` の URL。
    pub fn remote_url(&self, remote: &str) -> Option<String> {
        self.config(&format!("remote.{remote}.url"))
    }

    /// `git fetch --prune <remote>`。
    pub fn fetch(&self, remote: &str) -> Result<()> {
        self.run(&["fetch", "--prune", "--quiet", remote])?;
        Ok(())
    }

    /// 共通の祖先から `tip` 側で変わったパス。改名は削除と追加の両方を返す。
    pub(crate) fn changed_paths_since_merge_base(
        &self,
        base: &str,
        tip: &str,
        dir: &str,
    ) -> Result<Vec<String>> {
        let range = format!("{base}...{tip}");
        let mut args = vec![
            "--literal-pathspecs",
            "diff",
            "--no-ext-diff",
            "--no-renames",
            "--name-only",
            "-z",
            &range,
        ];
        if !dir.is_empty() {
            args.extend(["--", dir]);
        }
        let out = self.run(&args)?;
        Ok(out
            .split(|b| *b == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect())
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    //! テスト用のリポジトリ（origin の bare リポジトリと、その clone）。

    use std::path::{Path, PathBuf};
    use std::process::Command;

    pub fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// 作業ツリーと index を通さずに、`documents/` の直下に `docs`（名前, 内容）だけを持つ
    /// 親の無いコミットを作り、その OID を返す。ref は動かさない。Windows の作業ツリーや
    /// index に入れられない名前（`a:b.md` など。ほかの OS で書かれて main に残りうる）の文書を作るのに使う。
    pub fn commit_docs_without_worktree(dir: &Path, docs: &[(&str, &str)]) -> String {
        let g = super::Git::discover(dir).expect("discover");
        let blobs: Vec<(&str, String)> = docs
            .iter()
            .map(|(name, content)| (*name, g.hash_object(content.as_bytes(), true).unwrap()))
            .collect();
        let pairs: Vec<(&str, &str)> = blobs.iter().map(|(n, b)| (*n, b.as_str())).collect();
        let inner = g.mktree_blobs(&pairs).unwrap();
        let input = format!("040000 tree {inner}\tdocuments\0");
        let out = g
            .run_with(&["mktree", "-z"], Some(input.as_bytes()), &[])
            .unwrap();
        let tree = String::from_utf8_lossy(&out).trim().to_string();
        g.commit_tree(&tree, &[], "docs", true).unwrap()
    }

    pub struct TestRepo {
        pub _tmp: tempfile::TempDir,
        pub origin: PathBuf,
        pub clone: PathBuf,
    }

    impl TestRepo {
        /// main に1コミットある origin と、その clone を作る。
        pub fn new() -> Self {
            Self::with_object_format("sha1")
        }

        /// オブジェクト形式（`sha1` か `sha256`）を指定して作る。
        pub fn with_object_format(format: &str) -> Self {
            let fmt = format!("--object-format={format}");
            let tmp = tempfile::tempdir().expect("tempdir");
            let origin = tmp.path().join("origin.git");
            let clone = tmp.path().join("work");
            git(
                tmp.path(),
                &["init", "-q", "--bare", &fmt, "-b", "main", "origin.git"],
            );
            git(tmp.path(), &["init", "-q", &fmt, "-b", "main", "work"]);
            for (k, v) in [
                ("user.name", "Test User"),
                ("user.email", "test@example.com"),
                ("commit.gpgsign", "false"),
            ] {
                git(&clone, &["config", k, v]);
            }
            git(
                &clone,
                &["remote", "add", "origin", origin.to_str().unwrap()],
            );
            std::fs::write(clone.join("README.md"), "# test\n").unwrap();
            git(&clone, &["add", "."]);
            git(&clone, &["commit", "-q", "-m", "init"]);
            git(&clone, &["push", "-q", "-u", "origin", "main"]);
            git(&clone, &["remote", "set-head", "origin", "main"]);
            Self {
                _tmp: tmp,
                origin,
                clone,
            }
        }

        /// 作業ツリーにファイルを書き、commit して push する。
        pub fn commit_files(&self, files: &[(&str, &str)], msg: &str) {
            for (path, content) in files {
                let p = self.clone.join(path);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, content).unwrap();
            }
            git(&self.clone, &["add", "-A"]);
            git(&self.clone, &["commit", "-q", "-m", msg]);
            git(&self.clone, &["push", "-q", "origin", "HEAD:main"]);
            git(&self.clone, &["fetch", "-q", "origin"]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::TestRepo;
    use super::*;

    #[test]
    fn reads_tree_blobs_and_times() {
        let repo = TestRepo::new();
        repo.commit_files(
            &[
                ("documents/a.md", "A"),
                ("documents/日本 語.md", "B"),
                ("src/main.rs", "fn main() {}"),
            ],
            "add",
        );
        let git = Git::discover(&repo.clone).unwrap();
        let head = git.resolve_commit("origin/main").unwrap();
        let entries = git.ls_tree(&head, "documents").unwrap();
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["documents/a.md", "documents/日本 語.md"]);

        let oids: Vec<String> = entries.iter().map(|e| e.oid.clone()).collect();
        let blobs = git.read_blobs(&oids).unwrap();
        assert_eq!(blobs[&entries[0].oid], b"A");
        assert_eq!(blobs[&entries[1].oid], b"B");
        assert_eq!(git.read_file(&head, "documents/a.md").unwrap(), b"A");
        assert!(git.read_file(&head, "documents/none.md").is_none());

        let times = git.last_commit_times(&head, "documents").unwrap();
        assert!(times.contains_key("documents/日本 語.md"));
        assert!(!times.contains_key("src/main.rs"));

        assert_eq!(git.hash_object(b"A", false).unwrap(), entries[0].oid);
        assert!(
            git.top_level_names(&head)
                .unwrap()
                .contains(&"documents".to_string())
        );
        assert!(git.resolve_commit("origin/none").is_none());
    }

    /// mktree → commit-tree → update-ref を通しで行い、HEAD・ブランチ・作業ツリーが動かないことを確かめる。
    fn plumbing_roundtrip(repo: &TestRepo) {
        let git = Git::discover(&repo.clone).unwrap();
        let head_before = git.text(&["rev-parse", "HEAD"]).unwrap();
        let branch_before = git.text(&["symbolic-ref", "HEAD"]).unwrap();
        let status_before = git.text(&["status", "--porcelain"]).unwrap();

        let blob = git.hash_object(b"{}\n", true).unwrap();
        let tree = git
            .mktree_blobs(&[("a.json", &blob), ("日本 語.json", &blob)])
            .unwrap();
        let names = git.top_level_names(&tree).unwrap();
        assert_eq!(
            names,
            vec!["a.json".to_string(), "日本 語.json".to_string()]
        );

        let c1 = git.commit_tree(&tree, &[], "first", true).unwrap();
        // 親が無い
        assert_eq!(
            git.text(&["rev-list", "--parents", "-n1", &c1]).unwrap(),
            c1
        );
        assert_eq!(
            git.text(&["log", "-1", "--format=%an <%ae>|%cn <%ce>", &c1])
                .unwrap(),
            "docs+ <docs-plus@localhost>|docs+ <docs-plus@localhost>"
        );

        let r = "refs/heads/docs-plus-analytics";
        git.update_ref(r, &c1, None, "test: create").unwrap();
        assert_eq!(git.resolve_commit(r).unwrap(), c1);
        // 既にあるのに「まだ無い」指定は失敗
        let c2 = git.commit_tree(&tree, &[&c1], "second", true).unwrap();
        assert!(git.update_ref(r, &c2, None, "x").is_err());
        // 前の値が違えば失敗
        assert!(git.update_ref(r, &c2, Some(&head_before), "x").is_err());
        assert_eq!(git.resolve_commit(r).unwrap(), c1);
        // 前の値が合えば成功
        git.update_ref(r, &c2, Some(&c1), "test: advance").unwrap();
        assert_eq!(git.resolve_commit(r).unwrap(), c2);

        assert_eq!(git.text(&["rev-parse", "HEAD"]).unwrap(), head_before);
        assert_eq!(git.text(&["symbolic-ref", "HEAD"]).unwrap(), branch_before);
        assert_eq!(git.text(&["status", "--porcelain"]).unwrap(), status_before);
    }

    #[test]
    fn plumbing_creates_parentless_commit_and_ref() {
        plumbing_roundtrip(&TestRepo::new());
    }

    #[test]
    fn plumbing_works_with_sha256() {
        let repo = TestRepo::with_object_format("sha256");
        let git = Git::discover(&repo.clone).unwrap();
        let head = git.text(&["rev-parse", "HEAD"]).unwrap();
        assert_eq!(head.len(), 64);
        plumbing_roundtrip(&repo);
    }

    // 以下の stderr は git 2.55（Windows）の実際の出力の形。古い git の書き方も含める
    fn dubious_stderr(quoted_path: &str) -> String {
        format!(
            "fatal: detected dubious ownership in repository at 'x'\nTo add an exception for this directory, call:\n\n\tgit config --global --add safe.directory {quoted_path}\n"
        )
    }

    #[test]
    fn discover_error_suggests_safe_directory_for_dubious_ownership() {
        let start = Path::new("C:/My Repo/sub");
        for (quoted, path) in [
            ("C:/repo", "C:/repo"),
            ("'C:/My Repo'", "C:/My Repo"),
            ("'C:/it'\\''s'", "C:/it's"),
        ] {
            let e = discover_error(start, dubious_stderr(quoted).as_bytes(), Some(128));
            assert_eq!(e.code, Code::Git);
            // 主語は git の案内のルートで、start ではない
            assert!(
                e.message.contains(&format!("{path} はフォルダの所有者が")),
                "{}",
                e.message
            );
            assert!(!e.message.contains("My Repo/sub"), "{}", e.message);
            assert!(
                e.message.contains(&format!(
                    "git config --global --add safe.directory \"{path}\""
                )),
                "{}",
                e.message
            );
            assert!(
                !e.message.contains("リポジトリではありません"),
                "{}",
                e.message
            );
            assert!(!e.message.contains('\n'), "{}", e.message);
        }

        // 古い git（2.35.2）の書き方。パスは引用されない
        let e = discover_error(
            start,
            b"fatal: unsafe repository ('C:/My Repo' is owned by someone else)\nTo add an exception for this directory, call:\n\n\tgit config --global --add safe.directory C:/My Repo\n",
            Some(128),
        );
        assert_eq!(e.code, Code::Git);
        assert!(
            e.message
                .contains("git config --global --add safe.directory \"C:/My Repo\""),
            "{}",
            e.message
        );

        // 案内の行が見つからなければ、git の出力を 1 行で添える
        let e = discover_error(
            start,
            b"fatal: detected dubious ownership in repository at 'C:/x'\n",
            Some(128),
        );
        assert_eq!(e.code, Code::Git);
        // 取れなかったときは、start が所有者違いのフォルダだとは言わない
        assert!(
            e.message
                .contains("C:/My Repo/sub を含むリポジトリのルートのフォルダは"),
            "{}",
            e.message
        );
        assert!(
            !e.message.contains("C:/My Repo/sub はフォルダの所有者"),
            "{}",
            e.message
        );
        assert!(
            e.message.contains("<リポジトリのルートのパス>"),
            "{}",
            e.message
        );
        assert!(
            e.message.contains("detected dubious ownership"),
            "{}",
            e.message
        );
    }

    #[test]
    fn sq_dequote_restores_the_paths_git_quotes_for_sh() {
        // git は `'` と `!` を引用の外の `\'`・`\!` で書く。ここで確かめるのは引用を戻すことだけで、
        // 戻したパスを `"…"` に貼り付けたシェルでの展開（`!` の history 展開など）は対象外
        assert_eq!(sq_dequote("C:/repo").as_deref(), Some("C:/repo"));
        assert_eq!(sq_dequote("'C:/My Repo'").as_deref(), Some("C:/My Repo"));
        assert_eq!(sq_dequote("'C:/it'\\''s'").as_deref(), Some("C:/it's"));
        assert_eq!(sq_dequote("'C:/a'\\!'b'").as_deref(), Some("C:/a!b"));
        assert_eq!(sq_dequote("'C:/broken"), None);
    }

    #[test]
    fn discover_error_keeps_not_a_repository_as_invalid_argument() {
        let start = Path::new("C:/plain");
        for stderr in [
            "fatal: not a git repository (or any of the parent directories): .git\n",
            "fatal: Not a git repository (or any of the parent directories): .git\n",
            "fatal: not a git repository (or any parent up to mount point /mnt)\nStopping at filesystem boundary (GIT_DISCOVERY_ACROSS_FILESYSTEM not set).\n",
        ] {
            let e = discover_error(start, stderr.as_bytes(), Some(128));
            assert_eq!(e.code, Code::InvalidArgument, "{stderr}");
            assert!(
                e.message
                    .contains("git のリポジトリではありません: C:/plain"),
                "{}",
                e.message
            );
        }
    }

    #[test]
    fn discover_error_passes_other_reasons_in_one_line() {
        let start = Path::new("C:/broken");
        let e = discover_error(
            start,
            b"fatal: not a git repository: C:/broken/missing\n\nsecond line\n",
            Some(128),
        );
        assert_eq!(e.code, Code::Git);
        assert_eq!(
            e.message,
            "git のリポジトリを開けません: C:/broken: fatal: not a git repository: C:/broken/missing second line"
        );

        let e = discover_error(start, b"  \n", Some(128));
        assert_eq!(e.code, Code::Git);
        assert!(e.message.contains("終了コード 128"), "{}", e.message);
    }

    #[test]
    fn commit_tree_non_local_uses_configured_identity() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        let tree = git.mktree_blobs(&[]).unwrap();
        let c = git.commit_tree(&tree, &[], "m", false).unwrap();
        assert_eq!(
            git.text(&["log", "-1", "--format=%an", &c]).unwrap(),
            "Test User"
        );
    }
}
