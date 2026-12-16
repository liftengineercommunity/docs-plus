//! git CLI の呼び出し（SPEC 5.7: 認証は利用者の既存の git 設定に任せ、docs+ は資格情報を持たない）。
//!
//! 読むときは作業ツリーではなく git オブジェクト（`ls-tree` と `cat-file`）から読む（SPEC 5.2）。
//! 書くときも作業ツリーと今いるブランチには触らず、配管コマンド（`hash-object`・一時 index・
//! `commit-tree`・`update-ref`）だけでコミットを作る（OPEN_DECISIONS #12）。

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::error::{Code, Error, Result};

/// `push` の上限時間。
const PUSH_TIMEOUT: Duration = Duration::from_secs(60);

/// 子プロセスを止める。Windows では孫（フックなど）も含めて止める。
fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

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

impl Git {
    /// `start` を含むリポジトリを開く（`git rev-parse --show-toplevel`）。
    pub fn discover(start: &Path) -> Result<Self> {
        let out = Command::new("git")
            .arg("-C")
            .arg(start)
            .args(["rev-parse", "--show-toplevel"])
            .output()
            .map_err(|e| Error::new(Code::Git, format!("git を実行できません: {e}")))?;
        if !out.status.success() {
            return Err(Error::invalid(format!(
                "git のリポジトリではありません: {}（--repo でリポジトリを指定してください）",
                start.display()
            )));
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

    /// `<rev>:<path>` のオブジェクト ID（フォルダならツリー ID）。無ければ None。
    pub fn object_at(&self, rev: &str, path: &str) -> Option<String> {
        self.text(&["rev-parse", "--verify", "-q", &format!("{rev}:{path}")])
            .ok()
            .filter(|s| !s.is_empty())
    }

    /// 完全な ref（`refs/...`）のコミットにある `path`（フォルダ）のオブジェクト ID。
    /// ref やパスが本当に無いときだけ `Ok(None)`、それ以外の git の失敗（オブジェクトが壊れている・
    /// git を実行できない等）は Err にする。`object_at` は失敗も None にする（`rev-parse -q` は
    /// 失敗を黙って終了コード 1 にする）ので、結果をキャッシュする側ではこちらを使う。
    pub fn tree_at(&self, full_ref: &str, path: &str) -> Result<Option<String>> {
        // `for-each-ref` は ref が無くても成功で空を返し、失敗とは区別できる。
        let refs = self.text(&[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            full_ref,
        ])?;
        let Some(commit) = refs
            .lines()
            .find_map(|l| l.strip_prefix(full_ref)?.strip_prefix(' '))
        else {
            return Ok(None);
        };
        // `ls-tree`（-r なし）は、パスが無ければ成功で空、あれば `<mode> <type> <oid>\t<path>`。
        let out = self.run(&["ls-tree", "-z", "--full-tree", commit, "--", path])?;
        let line = String::from_utf8_lossy(&out);
        let oid = line
            .split('\0')
            .filter_map(|rec| rec.split_once('\t'))
            .filter(|(_, p)| *p == path)
            .find_map(|(meta, _)| {
                let mut it = meta.split(' ');
                let (_mode, kind, oid) = (it.next()?, it.next()?, it.next()?);
                (kind == "tree").then(|| oid.to_string())
            });
        Ok(oid)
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

    /// `base` のツリーのうち `path`（`/` 区切り）だけを `blob` に差し替えたツリーを作る。
    /// 一時 index（`tmp_index`）を `GIT_INDEX_FILE` でこのコマンドだけに渡して使い、終わったら消す。
    /// 作業ツリーにも本物の index にも触らない。戻り値はツリーの OID。
    pub fn tree_with_file(
        &self,
        base: &str,
        path: &str,
        blob: &str,
        tmp_index: &Path,
    ) -> Result<String> {
        let env = [("GIT_INDEX_FILE", tmp_index.as_os_str())];
        let result = (|| -> Result<String> {
            self.run_with(&["read-tree", base], None, &env)?;
            let info = format!("100644,{blob},{path}");
            self.run_with(&["update-index", "--add", "--cacheinfo", &info], None, &env)?;
            let out = self.run_with(&["write-tree"], None, &env)?;
            Ok(String::from_utf8_lossy(&out).trim().to_string())
        })();
        let _ = std::fs::remove_file(tmp_index);
        result
    }

    /// `git push <remote> <refspec>`。force はしない（fast-forward でなければ失敗する）。
    ///
    /// 対話の資格情報の入力は止める（ロックを持ったまま待ち続けないため）。pre-push フックは
    /// 実行する（`--no-verify` は付けない）ので、`PUSH_TIMEOUT` で上限を付ける。
    pub fn push(&self, remote: &str, refspec: &str) -> Result<()> {
        self.push_with_timeout(remote, refspec, PUSH_TIMEOUT)
    }

    /// `push` の本体。`timeout` を超えたら子プロセスを止めて Err にする（テストで短い時間を渡せる）。
    pub(crate) fn push_with_timeout(
        &self,
        remote: &str,
        refspec: &str,
        timeout: Duration,
    ) -> Result<()> {
        let args = ["push", "--quiet", remote, refspec];
        let mut c = self.command();
        c.args(["-c", "credential.interactive=never"]);
        c.args(args);
        c.env("GCM_INTERACTIVE", "never");
        c.env("GIT_TERMINAL_PROMPT", "0");
        c.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c
            .spawn()
            .map_err(|e| Error::new(Code::Git, format!("git を実行できません: {e}")))?;
        // パイプが詰まらないよう、出力は別スレッドで読む
        let mut err_pipe = child.stderr.take().expect("stderr を piped にした");
        let mut out_pipe = child.stdout.take().expect("stdout を piped にした");
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err_pipe.read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
        std::thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = out_pipe.read_to_end(&mut sink);
        });
        let start = Instant::now();
        let status = loop {
            if let Some(s) = child.try_wait()? {
                break s;
            }
            if start.elapsed() >= timeout {
                kill_tree(&mut child);
                // 読み取りスレッドは、孫プロセスがパイプを持っていると終わらないので待たない
                return Err(Error::new(
                    Code::Git,
                    format!(
                        "git push が {} 秒以内に終わらなかったため止めました（認証の入力待ち・pre-push フック・ネットワークの可能性があります）",
                        timeout.as_secs_f32()
                    ),
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if !status.success() {
            let stderr = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
            return Err(git_error(&args, &stderr));
        }
        Ok(())
    }

    /// `remote` の `branch` だけを `refs/remotes/<remote>/<branch>` に取り込む。
    pub fn fetch_branch(&self, remote: &str, branch: &str) -> Result<()> {
        let spec = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
        self.run(&["fetch", "--quiet", remote, &spec])?;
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

    /// `rev` のコミットのルートのツリーのオブジェクト（ゆるいファイル）を消して、
    /// そのコミットを読むと git が失敗する状態にする。
    pub fn delete_root_tree_object(dir: &Path, rev: &str) {
        let tree = git(dir, &["rev-parse", &format!("{rev}^{{tree}}")]);
        delete_loose_object(dir, &tree);
    }

    /// ゆるいオブジェクト（`oid`）のファイルを消して、そのオブジェクトを読むと git が失敗する状態にする。
    pub fn delete_loose_object(dir: &Path, oid: &str) {
        let p = dir.join(".git/objects").join(&oid[..2]).join(&oid[2..]);
        let mut perm = std::fs::metadata(&p)
            .expect("ゆるいオブジェクト")
            .permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&p, perm).unwrap();
        std::fs::remove_file(&p).unwrap();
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

        /// 別の clone から main を進める。自分の clone（`clone`）は fetch しない。
        pub fn push_from_other(&self, files: &[(&str, &str)], msg: &str) {
            let parent = self.clone.parent().unwrap();
            let other = parent.join("other");
            if !other.exists() {
                git(
                    parent,
                    &["clone", "-q", self.origin.to_str().unwrap(), "other"],
                );
                git(&other, &["config", "user.name", "Other"]);
                git(&other, &["config", "user.email", "other@example.com"]);
                git(&other, &["config", "commit.gpgsign", "false"]);
            }
            git(&other, &["pull", "-q", "--ff-only"]);
            for (path, content) in files {
                let p = other.join(path);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, content).unwrap();
            }
            git(&other, &["add", "-A"]);
            git(&other, &["commit", "-q", "-m", msg]);
            git(&other, &["push", "-q", "origin", "HEAD:main"]);
        }

        /// origin への push を、`msg` を添えて拒否するようにする（pre-receive フック）。
        pub fn reject_pushes(&self, msg: &str) {
            let hooks = self.origin.join("hooks");
            std::fs::create_dir_all(&hooks).unwrap();
            let hook = hooks.join("pre-receive");
            let body = format!("#!/bin/sh\necho \"{msg}\" >&2\nexit 1\n");
            std::fs::write(&hook, body).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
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

    #[test]
    fn push_times_out_with_err() {
        let repo = TestRepo::new();
        let hook = repo.clone.join(".git").join("hooks").join("pre-push");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\nsleep 20\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let git = Git::discover(&repo.clone).unwrap();
        let start = Instant::now();
        let e = git
            .push_with_timeout("origin", "HEAD:refs/heads/slow", Duration::from_millis(800))
            .unwrap_err();
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "{:?}",
            start.elapsed()
        );
        assert!(e.message.contains("終わらなかった"), "{}", e.message);
        // フックが無ければ普通に通る
        std::fs::remove_file(&hook).unwrap();
        git.push_with_timeout("origin", "HEAD:refs/heads/fast", Duration::from_secs(30))
            .unwrap();
        let heads = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo.origin)
            .args(["rev-parse", "--verify", "refs/heads/fast"])
            .status()
            .unwrap();
        assert!(heads.success());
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

    fn tree_ops_check(repo: &TestRepo) {
        let git = Git::discover(&repo.clone).unwrap();
        repo.commit_files(
            &[
                ("documents/a.md", "A"),
                ("analytics/alice.json", "old"),
                ("analytics/bob.json", "bob"),
            ],
            "seed",
        );
        let base = git.resolve_commit("origin/main").unwrap();
        let base_tree = git
            .text(&["rev-parse", &format!("{base}^{{tree}}")])
            .unwrap();
        let head_before = git.text(&["rev-parse", "HEAD"]).unwrap();
        let status_before = git.text(&["status", "--porcelain"]).unwrap();
        let index_before = git.text(&["ls-files", "-s"]).unwrap();

        let blob = git.hash_object(b"new", true).unwrap();
        let tmp = repo.clone.join(".git").join("tmp-index-test");
        let tree = git
            .tree_with_file(&base, "analytics/alice.json", &blob, &tmp)
            .unwrap();
        assert_ne!(tree, base_tree);
        assert_eq!(
            git.text(&["rev-parse", &format!("{tree}:analytics/alice.json")])
                .unwrap(),
            blob
        );
        for p in ["analytics/bob.json", "documents/a.md", "README.md"] {
            assert_eq!(
                git.text(&["rev-parse", &format!("{tree}:{p}")]).unwrap(),
                git.text(&["rev-parse", &format!("{base_tree}:{p}")])
                    .unwrap(),
                "{p}"
            );
        }
        // 新しいファイルの追加も、同じ内容への差し替え（変化なし）もできる
        let added = git
            .tree_with_file(&base, "analytics/carol.json", &blob, &tmp)
            .unwrap();
        assert!(
            git.text(&["ls-tree", "-r", "--name-only", &added])
                .unwrap()
                .contains("analytics/carol.json")
        );
        let orig = git
            .text(&["rev-parse", &format!("{base_tree}:analytics/alice.json")])
            .unwrap();
        assert_eq!(
            git.tree_with_file(&base, "analytics/alice.json", &orig, &tmp)
                .unwrap(),
            base_tree
        );

        assert!(!tmp.exists());
        assert_eq!(git.text(&["rev-parse", "HEAD"]).unwrap(), head_before);
        assert_eq!(git.text(&["status", "--porcelain"]).unwrap(), status_before);
        assert_eq!(git.text(&["ls-files", "-s"]).unwrap(), index_before);
        // 失敗しても一時 index は残らない
        assert!(
            git.tree_with_file("no-such-rev", "a.json", &blob, &tmp)
                .is_err()
        );
        assert!(!tmp.exists());
    }

    #[test]
    fn tree_with_file_replaces_only_that_file() {
        tree_ops_check(&TestRepo::new());
    }

    #[test]
    fn tree_with_file_works_with_sha256() {
        tree_ops_check(&TestRepo::with_object_format("sha256"));
    }

    #[test]
    fn push_fast_forward_works_and_non_ff_fails_without_force() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        let base = git.resolve_commit("origin/main").unwrap();
        let blob = git.hash_object(b"mine", true).unwrap();
        let tmp = repo.clone.join(".git").join("tmp-index-push");

        let t1 = git
            .tree_with_file(&base, "analytics/me.json", &blob, &tmp)
            .unwrap();
        let c1 = git.commit_tree(&t1, &[&base], "mine 1", true).unwrap();
        git.push("origin", &format!("{c1}:refs/heads/main"))
            .unwrap();
        assert_eq!(
            git.text(&[
                "--git-dir",
                repo.origin.to_str().unwrap(),
                "rev-parse",
                "main"
            ])
            .unwrap(),
            c1
        );

        // 別の人が先に進める → base から作ったコミットは fast-forward でない
        repo.push_from_other(&[("x.txt", "x")], "other");
        let other_head = git
            .text(&[
                "--git-dir",
                repo.origin.to_str().unwrap(),
                "rev-parse",
                "main",
            ])
            .unwrap();
        let blob2 = git.hash_object(b"mine2", true).unwrap();
        let t2 = git
            .tree_with_file(&c1, "analytics/me.json", &blob2, &tmp)
            .unwrap();
        let c2 = git.commit_tree(&t2, &[&c1], "mine 2", true).unwrap();
        assert!(
            git.push("origin", &format!("{c2}:refs/heads/main"))
                .is_err()
        );
        assert_eq!(
            git.text(&[
                "--git-dir",
                repo.origin.to_str().unwrap(),
                "rev-parse",
                "main"
            ])
            .unwrap(),
            other_head
        );
    }

    #[test]
    fn fetch_branch_updates_only_that_remote_branch() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        git.text(&["push", "-q", "origin", "HEAD:refs/heads/side"])
            .unwrap();
        git.fetch_branch("origin", "side").unwrap();
        let side_before = git.resolve_commit("origin/side").unwrap();
        let main_before = git.resolve_commit("origin/main").unwrap();
        let local_main = git.text(&["rev-parse", "main"]).unwrap();

        repo.push_from_other(&[("x.txt", "x")], "other");
        // push_from_other は自分の clone を fetch しない
        assert_eq!(git.resolve_commit("origin/main").unwrap(), main_before);
        git.text(&[
            "--git-dir",
            repo.origin.to_str().unwrap(),
            "update-ref",
            "refs/heads/side",
            "refs/heads/main",
        ])
        .unwrap();

        git.fetch_branch("origin", "main").unwrap();
        let new_main = git.resolve_commit("origin/main").unwrap();
        assert_ne!(new_main, main_before);
        assert_eq!(git.resolve_commit("origin/side").unwrap(), side_before);
        assert_eq!(git.text(&["rev-parse", "main"]).unwrap(), local_main);
    }

    #[test]
    fn reject_pushes_puts_message_in_error() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        repo.reject_pushes("権限がありません-denied");
        let head = git.text(&["rev-parse", "HEAD"]).unwrap();
        let err = git
            .push("origin", &format!("{head}:refs/heads/other"))
            .unwrap_err();
        assert!(err.to_string().contains("権限がありません-denied"), "{err}");
    }
}
