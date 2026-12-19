//! git CLI の呼び出し（SPEC 5.7: 認証は利用者の既存の git 設定に任せ、docs+ は資格情報を持たない）。
//!
//! 読むときは作業ツリーではなく git オブジェクト（`ls-tree` と `cat-file`）から読む（SPEC 5.2）。
//! 書くときも作業ツリーと今いるブランチには触らず、配管コマンド（`hash-object`・`mktree`・
//! `commit-tree`・`update-ref`）だけでコミットを作る（OPEN_DECISIONS #12）。

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::error::{Code, Error, Result};

/// 対話せずに実行する子プロセス。Windows の GUI から起動したときもコンソールを作らない。
/// 標準入出力の捕捉や、プロセスの終了方法は呼び出し側で設定する。
pub(crate) fn background_command(program: impl AsRef<OsStr>) -> Command {
    let command = Command::new(program);
    #[cfg(windows)]
    let command = {
        use std::os::windows::process::CommandExt;
        // WinBase.h の CREATE_NO_WINDOW。コンソールアプリをコンソールなしで起動する。
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut command = command;
        command.creation_flags(CREATE_NO_WINDOW);
        command
    };
    command
}

/// `push` の上限時間。push はロックを持ったまま行うので、そのあいだ書き込みを待たせてよい上限として決めた。
/// ふつうの push は数秒で終わり、重めの pre-push フックや遅いネットワークにも足りる一方、ログイン画面の
/// 入力待ちなどで止まったときにロックを持ち続けない長さ。（ssh の鍵のパスフレーズは `BatchMode` で待たずに失敗させるので、ここまで待つのは、それ以外の理由で止まったとき）
const PUSH_TIMEOUT: Duration = Duration::from_secs(60);

/// push が終わったかを確かめる間隔。push は数秒かかるので、終わってから気づくまでの遅れ（最大でこの値）は
/// 気にならず、確かめる回数も少なくて済む長さ。
const PUSH_POLL_INTERVAL: Duration = Duration::from_millis(20);

/// git が失敗で終わったあと、stderr を読み終えるのを待つ上限。git とその子が終われば stderr はすぐ閉じるので
/// ふつうは待たない。フックが起こしたプロセスが stderr を持ち続けるときに、失敗の報告を長く止めないための上限。
const PUSH_STDERR_WAIT: Duration = Duration::from_secs(2);

/// 子プロセスを、孫（フックや remote helper）ごと止められるように起動する設定をする。
/// Unix では子をプロセスグループの長にする（`kill_tree` でグループごと止める）。Windows では何もしない
/// （`taskkill /T` が子孫をたどる）。
fn spawn_in_own_group(c: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    #[cfg(not(unix))]
    let _ = c;
}

/// 子プロセスを、孫（フックや remote helper など）も含めて止める。
/// Unix では `spawn_in_own_group` で起動した子のプロセスグループごと SIGKILL を送る。
fn kill_tree(child: &mut Child) {
    #[cfg(windows)]
    {
        let _ = background_command("taskkill")
            .args(["/F", "/T", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        // 子はグループの長なので、グループ ID は子の PID と同じ。シェルの組み込みの kill で送る
        // （依存も unsafe も増やさない。sh は git のフックを動かすのにも要るので、必ずある）
        let _ = Command::new("sh")
            .args([
                "-c",
                "kill -s KILL -- \"-$1\"",
                "sh",
                &child.id().to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// 時間切れのエラーの文言に入れる印。`is_timeout` と、push の失敗の分類（analytics）が見分けに使う。
pub(crate) const TIMED_OUT_MARK: &str = "秒以内に終わらなかった";

/// `push`・`fetch_branch` が時間切れで止められたときのエラーか（同じ原因で続けて試しても、
/// ロックを持ったまま待つ時間が増えるだけなので、呼び出し側はやり直さない）。
pub fn is_timeout(e: &Error) -> bool {
    // 失敗の文言（`に失敗しました: <git の出力>`）に、フックなどが同じ語を出しても取り違えない
    e.message.contains(TIMED_OUT_MARK) && !e.message.contains("に失敗しました")
}

/// `child` が終わるのを `timeout` まで待つ。`poll` は `Child::try_wait`（テストで失敗を差し込める）。
/// 時間切れのときと、`poll` が Err を返したときは、子を孫ごと止めてから Err を返す。
fn wait_with_timeout(
    child: &mut Child,
    what: &str,
    timeout: Duration,
    mut poll: impl FnMut(&mut Child) -> std::io::Result<Option<std::process::ExitStatus>>,
) -> Result<std::process::ExitStatus> {
    let start = Instant::now();
    loop {
        match poll(child) {
            Ok(Some(s)) => return Ok(s),
            Ok(None) => {}
            Err(e) => {
                kill_tree(child);
                return Err(Error::new(
                    Code::Git,
                    format!("{what} の終了を確かめられなかったため止めました: {e}"),
                ));
            }
        }
        if start.elapsed() >= timeout {
            kill_tree(child);
            return Err(Error::new(
                Code::Git,
                format!(
                    "{what} が {} {TIMED_OUT_MARK}ため止めました（認証の入力待ち・pre-push フック・ネットワークの可能性があります）",
                    timeout.as_secs_f32()
                ),
            ));
        }
        std::thread::sleep(PUSH_POLL_INTERVAL);
    }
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

/// `edit_tree` で、ツリーの直下の1つの名前に当てる変更。
#[derive(Default)]
struct HeadEdits<'a> {
    /// その名前そのものに書く blob（None は削除）。その名前に変更が無ければ None
    here: Option<Option<&'a str>>,
    /// その名前の下のパス（その名前からの相対）→ blob（None は削除）
    below: Vec<(&'a str, Option<&'a str>)>,
}

/// `ls-tree -z` の1行（`edit_tree` 用。名前はバイト列のまま持つ）。
#[derive(Debug, Clone)]
struct RawTreeEntry {
    mode: String,
    kind: String,
    oid: String,
    name: Vec<u8>,
}

/// 1つのリポジトリに対する git の操作。
#[derive(Debug, Clone)]
pub struct Git {
    root: PathBuf,
}

fn git_error(args: &[&str], stderr: &[u8]) -> Error {
    let msg = String::from_utf8_lossy(stderr).trim().to_string();
    // 先頭の `-c <設定>` は飛ばして、サブコマンドの名前を出す
    let mut rest = args.iter();
    let mut name = "";
    while let Some(a) = rest.next() {
        if *a == "-c" {
            rest.next();
        } else {
            name = a;
            break;
        }
    }
    Error::new(Code::Git, format!("git {name} に失敗しました: {msg}"))
}

/// ssh の鍵のパスフレーズなど、対話の入力を求めさせないために `ssh` へ足すオプション。
const SSH_BATCH_OPTION: &str = "-o BatchMode=yes";

/// push のとき `GIT_SSH_COMMAND` に渡す、対話しない ssh のコマンド。足す必要が無い・足してはいけないときは None。
///
/// 元のコマンドは、優先順位のとおり `GIT_SSH_COMMAND`（環境変数）→ `core.sshCommand`（git の設定）→ 既定の `ssh` の順に選ぶ。
/// 利用者が自分で決めた ssh（鍵・ポート・踏み台など）を壊さないよう、元のコマンドの後ろにオプションを足す
/// （ssh は先に書かれた `-o` を優先するので、利用者が `BatchMode` を自分で決めていればそれが残る）。
/// `GIT_SSH`（プログラムの指定）だけがある人と、ssh 以外のプログラム（plink など `-o` を知らないもの）は触らない。
fn batch_ssh_command(
    env_command: Option<&str>,
    config_command: Option<&str>,
    git_ssh_program_set: bool,
) -> Option<String> {
    let base = match (env_command, config_command) {
        (Some(c), _) if !c.trim().is_empty() => c.trim(),
        (_, Some(c)) if !c.trim().is_empty() => c.trim(),
        _ if git_ssh_program_set => return None,
        _ => "ssh",
    };
    let program = if let Some(rest) = base.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        base.split_whitespace().next().unwrap_or("")
    };
    let file = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let lower = file.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    if stem != "ssh" || base.to_ascii_lowercase().contains("batchmode=") {
        return None;
    }
    Some(format!("{base} {SSH_BATCH_OPTION}"))
}

/// ssh に関する環境変数（`GIT_SSH_COMMAND`・`GIT_SSH`）の値。読むのは `from_process` の 1 か所だけにし、
/// テストは `none` で「設定なし」を渡す（`std::env::set_var` は並行するテストに影響するので使わない）。
struct SshEnv {
    command: Option<String>,
    program_set: bool,
    /// 子プロセスの環境変数から `GIT_SSH_COMMAND`・`GIT_SSH` を外す（テストだけ）
    scrub: bool,
}

impl SshEnv {
    fn from_process() -> Self {
        Self {
            command: std::env::var("GIT_SSH_COMMAND").ok(),
            program_set: std::env::var_os("GIT_SSH").is_some_and(|v| !v.is_empty()),
            scrub: false,
        }
    }

    #[cfg(test)]
    fn none() -> Self {
        Self {
            command: None,
            program_set: false,
            scrub: true,
        }
    }
}

/// https で資格情報が保存されていないときの手順。`git push` を手で打つ案内にしないのは、上流のないブランチでは
/// 通信の前に失敗して資格情報が保存されず、上流を付けると origin にブランチができ、公開ブランチに未 push のコミットがあればそれを送るため。
pub(crate) const HTTPS_CREDENTIAL_GUIDE: &str = "https なら資格情報ヘルパー（git credential）にサインインを保存してから、もう一度実行してください";

/// push の失敗の文言に、認証が通らなかったときの次の手順を足す（該当しなければそのまま）。
fn with_auth_hint(message: String) -> String {
    let lower = message.to_lowercase();
    let auth = lower.contains("permission denied (publickey")
        || lower.contains("permission denied (password")
        || lower.contains("permission denied (keyboard-interactive")
        || lower.contains("host key verification failed")
        || lower.contains("terminal prompts disabled")
        || lower.contains("could not read username")
        || lower.contains("could not read password")
        || lower.contains("authentication failed");
    if !auth {
        return message;
    }
    format!(
        "{message}\n認証で対話が必要だった可能性があります（docs+ は push のときに入力を待たず、すぐ失敗させます）。\
         ssh なら鍵を ssh-agent に登録し（ssh-add）、初めてつなぐホストなら先に ssh で一度つないでホストの鍵を確かめ、パスワードだけで入れるサーバーは鍵認証に切り替え（docs+ はパスワードを聞かない）、{HTTPS_CREDENTIAL_GUIDE}。\
         記録はローカルに残っており、次回に送り直します"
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
        let out = background_command("git")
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
        let mut c = background_command("git");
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
        // `--missing` は付けない。記録の blob はどれもこの clone で `hash-object -w` したもの
        // （ローカルだけのブランチから `ls-tree` で読んだものも含む）なので、手元に無ければ壊れている
        let out = self.run_with(&["mktree", "-z"], Some(&input), &[])?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    /// ツリー `tree` に `changes`（リポジトリのルートからの `/` 区切りのパス → blob の OID。None は削除）を
    /// 当てたツリーを作る。戻り値は新しいツリーの OID。
    ///
    /// 一時 index は使わず、変えるパスの途中のツリーだけを `ls-tree` で読み、`mktree` で作り直す。
    /// git for Windows は index に入れるパスを検証するので、Windows で使えない名前（`con.md`・`a:b.md` など）が
    /// ほかの OS から木に入っていると、`read-tree` が拒んで何も書けなくなるため。
    ///
    /// - 書くファイルは `100644` にする。変えないエントリはモードも OID もそのまま残す
    /// - 消して空になったフォルダは木から除く。無いパスの削除は何もしない
    /// - 空の区切り・`.`・`..` を含むパスと、ファイルとフォルダの食い違いはエラーにする
    /// - `.git`（とその別名）を含むパスに書くのはエラーにする。消すのは、木から取り除くだけなのでできる
    ///   （ほかの手段で入ってしまった文書を消せるように）
    pub fn edit_tree(&self, tree: &str, changes: &[(&str, Option<&str>)]) -> Result<String> {
        for (path, blob) in changes {
            // 木に入りえない名前なので、消すときも断る（取り違えたパスを「無いので何もしない」にしない）
            if path.contains('\0')
                || path
                    .split('/')
                    .any(|part| part.is_empty() || part == "." || part == "..")
            {
                return Err(Error::invalid(format!(
                    "ツリーに入れられないパスです（空・`.`・`..` のフォルダ名・ファイル名と NUL 文字は使えません）: {path:?}"
                )));
            }
            // git は `\` も区切りとみなすので、`\` で分けたそれぞれを確かめる
            let dotgit = path
                .split('/')
                .find(|part| part.split('\\').any(crate::paths::is_dot_git_alias));
            if let (Some(part), Some(_)) = (dotgit, blob) {
                return Err(Error::invalid(format!(
                    "ツリーに入れられないパスです（{part:?} は git が `.git` とみなす名前なので、フォルダ名・ファイル名に\
                     使えません。名前を変えてください。既にある文書なら、delete してから別の名前で add してください）: \
                     {path:?}"
                )));
            }
        }
        match self.edit_subtree(Some(tree), "", changes)? {
            Some(t) => Ok(t),
            None => self.mktree_entries(&[]),
        }
    }

    /// `edit_tree` の本体。`changes` のパスは `tree` からの相対で、`prefix` は `tree` の
    /// ルートからのパス（ルートなら空、それ以外は `/` で終わる。エラーのメッセージに使う）。空になったら None。
    fn edit_subtree(
        &self,
        tree: Option<&str>,
        prefix: &str,
        changes: &[(&str, Option<&str>)],
    ) -> Result<Option<String>> {
        let mut entries = match tree {
            Some(t) => self.tree_entries(t)?,
            None => Vec::new(),
        };
        // 先頭の区切りごとにまとめる（同じパスが何度も来たら最後のものを使う）
        let mut groups: std::collections::BTreeMap<&str, HeadEdits> = Default::default();
        for (path, blob) in changes {
            match path.split_once('/') {
                Some((head, rest)) => groups.entry(head).or_default().below.push((rest, *blob)),
                None => groups.entry(path).or_default().here = Some(*blob),
            }
        }
        for (head, group) in groups {
            let pos = entries.iter().position(|e| e.name == head.as_bytes());
            let existing_tree = pos
                .filter(|i| entries[*i].kind == "tree")
                .map(|i| entries[i].oid.clone());
            // エラーには、どのパスを直せばよいか分かるよう、ルートからのパスを入れる。
            // パスを変えれば直る誤りなので invalid_argument にする
            let here_path = format!("{prefix}{head}");
            let below_path = |rest: &str| format!("{here_path}/{rest}");
            let new_entry = match group.here {
                Some(_) if !group.below.is_empty() => {
                    return Err(Error::invalid(format!(
                        "{here_path} と {} を同時に変えると、{here_path} をファイルとフォルダの両方として扱うことになるため、書けません。別のパスにしてください",
                        below_path(group.below[0].0)
                    )));
                }
                // `head` そのものを書く・消す
                Some(Some(_)) if existing_tree.is_some() => {
                    return Err(Error::invalid(format!(
                        "{here_path} は既にフォルダなので、同じ名前のファイルは書けません。別のパスにしてください"
                    )));
                }
                // 書くファイルは通常のファイル（100644）にする
                Some(Some(blob)) => Some(RawTreeEntry {
                    mode: "100644".into(),
                    kind: "blob".into(),
                    oid: blob.into(),
                    name: head.as_bytes().to_vec(),
                }),
                Some(None) if existing_tree.is_some() => continue,
                Some(None) => None,
                // `head` の下を書く・消す
                None if pos.is_some() && existing_tree.is_none() => {
                    // 同じ名前のファイルがある。消すだけなら、そもそも無いパスなので何もしない
                    let Some((rest, _)) = group.below.iter().find(|(_, blob)| blob.is_some())
                    else {
                        continue;
                    };
                    return Err(Error::invalid(format!(
                        "{here_path} は既にファイルなので、その下の {} は書けません。別のパスにしてください",
                        below_path(rest)
                    )));
                }
                None => self
                    .edit_subtree(
                        existing_tree.as_deref(),
                        &format!("{here_path}/"),
                        &group.below,
                    )?
                    .map(|sub| RawTreeEntry {
                        mode: "040000".into(),
                        kind: "tree".into(),
                        oid: sub,
                        name: head.as_bytes().to_vec(),
                    }),
            };
            match (pos, new_entry) {
                (Some(i), Some(e)) => entries[i] = e,
                (Some(i), None) => {
                    entries.remove(i);
                }
                (None, Some(e)) => entries.push(e),
                (None, None) => {}
            }
        }
        if entries.is_empty() {
            return Ok(None);
        }
        self.mktree_entries(&entries).map(Some)
    }

    /// ツリーの直下のエントリ（`ls-tree -z`）。名前は UTF-8 とは限らないので、バイト列のまま持つ。
    fn tree_entries(&self, tree: &str) -> Result<Vec<RawTreeEntry>> {
        let out = self.run(&["ls-tree", "-z", tree])?;
        let mut entries = Vec::new();
        for rec in out.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            // 読めない行を飛ばすと、そのエントリが新しい木から黙って消えるので、エラーにする
            let bad = || {
                Error::new(
                    Code::Git,
                    format!(
                        "git ls-tree の出力を読めません: {:?}",
                        String::from_utf8_lossy(rec)
                    ),
                )
            };
            let tab = rec.iter().position(|b| *b == b'\t').ok_or_else(bad)?;
            let meta = std::str::from_utf8(&rec[..tab]).map_err(|_| bad())?;
            let mut it = meta.split(' ');
            let (Some(mode), Some(kind), Some(oid), None) =
                (it.next(), it.next(), it.next(), it.next())
            else {
                return Err(bad());
            };
            let valid = !mode.is_empty()
                && mode.bytes().all(|b| b.is_ascii_digit())
                && matches!(kind, "blob" | "tree" | "commit")
                && !oid.is_empty()
                && oid.bytes().all(|b| b.is_ascii_hexdigit())
                && tab + 1 < rec.len();
            if !valid {
                return Err(bad());
            }
            entries.push(RawTreeEntry {
                mode: mode.to_string(),
                kind: kind.to_string(),
                oid: oid.to_string(),
                name: rec[tab + 1..].to_vec(),
            });
        }
        Ok(entries)
    }

    /// エントリからツリーを作る（`mktree -z`）。`mktree` が並べ直すので、順番はそろえなくてよい。
    ///
    /// `--missing` を付けて、エントリの指すオブジェクトが手元にあるかは確かめない。変えないエントリは
    /// `ls-tree` で読んだものをそのまま渡すだけだが、blob を持たない部分 clone（`--filter=blob:none`）では、
    /// fetch しただけの公開ブランチの blob が手元に無く、確かめると `mktree` が失敗するため
    /// （一時 index の `write-tree` は、足りない blob を取りに行って通っていた）。
    fn mktree_entries(&self, entries: &[RawTreeEntry]) -> Result<String> {
        let mut input = Vec::new();
        for e in entries {
            input.extend_from_slice(format!("{} {} {}\t", e.mode, e.kind, e.oid).as_bytes());
            input.extend_from_slice(&e.name);
            input.push(0);
        }
        let out = self.run_with(&["mktree", "-z", "--missing"], Some(&input), &[])?;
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
        // 一時 index はツリーを作るためだけに使い、取り出さない。Windows の git は、main のどこかに Windows で
        // 使えない名前（Linux で入れた `aux.md` など）があると read-tree で `invalid path` にして止まるので、
        // その確認（core.protectNTFS・core.protectHFS）を外す。外さないと、記録の push が毎回失敗する
        let run = |args: &[&str]| {
            let mut full = vec![
                "-c",
                "core.protectNTFS=false",
                "-c",
                "core.protectHFS=false",
            ];
            full.extend_from_slice(args);
            self.run_with(&full, None, &env)
        };
        let result = (|| -> Result<String> {
            run(&["read-tree", base])?;
            let info = format!("100644,{blob},{path}");
            run(&["update-index", "--add", "--cacheinfo", &info])?;
            let out = run(&["write-tree"])?;
            Ok(String::from_utf8_lossy(&out).trim().to_string())
        })();
        let _ = std::fs::remove_file(tmp_index);
        // git が途中で失敗すると、index のロックのファイルが残ることがある（名前は毎回変わるので溜まる）
        let mut lock = tmp_index.as_os_str().to_owned();
        lock.push(".lock");
        let _ = std::fs::remove_file(lock);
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
        self.run_network(&["push", "--quiet", remote, refspec], timeout)
    }

    /// ネットワークに出る git（push・fetch）を、対話させず、`timeout` までで動かす。
    /// 起動するときは自分のプロセスグループの長にし、超えたら孫（フック・remote helper）ごと止める。
    /// どれも書き込みのロックを持ったまま呼ばれるので、止まったままにしない。
    fn run_network(&self, args: &[&str], timeout: Duration) -> Result<()> {
        self.run_network_with(args, timeout, &SshEnv::from_process())
    }

    fn run_network_with(&self, args: &[&str], timeout: Duration, ssh: &SshEnv) -> Result<()> {
        let what = format!("git {}", args[0]);
        let mut c = self.command();
        // `credential.interactive` は Git Credential Manager の設定（素の git は `GIT_TERMINAL_PROMPT=0` で止まる）
        c.args(["-c", "credential.interactive=never"]);
        c.args(args);
        c.env("GCM_INTERACTIVE", "never");
        // push は別のプロセスグループで動くので、ssh の鍵のパスフレーズの入力は端末から受け取れず、
        // 待ったまま `timeout` まで止まる。待たずにすぐ失敗させる（記録はローカルに残り、次に回る）
        if ssh.scrub {
            c.env_remove("GIT_SSH_COMMAND").env_remove("GIT_SSH");
        }
        if let Some(cmd) = batch_ssh_command(
            ssh.command.as_deref(),
            self.config("core.sshCommand").as_deref(),
            ssh.program_set,
        ) {
            c.env("GIT_SSH_COMMAND", cmd);
        }
        c.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        spawn_in_own_group(&mut c);
        let mut child = c
            .spawn()
            .map_err(|e| Error::new(Code::Git, format!("git を実行できません: {e}")))?;
        // パイプが詰まらないよう、出力は別スレッドで読む。孫プロセスがパイプを持っている間は終わらない。
        // タイムアウトのときは孫ごと止めるので、パイプが閉じて終わる。git が自分で終わったときは孫を止めない
        // （フックが意図して残したプロセスかもしれない）ので、その孫が終わるまでスレッドは残る
        let mut err_pipe = child.stderr.take().expect("stderr を piped にした");
        let mut out_pipe = child.stdout.take().expect("stdout を piped にした");
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err_pipe.read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut out_pipe, &mut std::io::sink());
        });
        let status = wait_with_timeout(&mut child, &what, timeout, Child::try_wait)?;
        if !status.success() {
            let Ok(stderr) = rx.recv_timeout(PUSH_STDERR_WAIT) else {
                return Err(Error::new(
                    Code::Git,
                    format!(
                        "{what} に失敗しました（{status}）。理由を受け取れませんでした（フックが起こしたプロセスが出力を持ったままの可能性があります）。\
                         フックを確かめるか、{what} を手で実行して理由を見てください"
                    ),
                ));
            };
            let mut e = git_error(args, &stderr);
            e.message = with_auth_hint(e.message);
            return Err(e);
        }
        Ok(())
    }

    /// `remote` の `branch` だけを `refs/remotes/<remote>/<branch>` に取り込む。
    pub fn fetch_branch(&self, remote: &str, branch: &str) -> Result<()> {
        let spec = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
        // push のあとの取り込み。push と同じ理由で、対話させず時間も区切る
        self.run_network(&["fetch", "--quiet", remote, &spec], PUSH_TIMEOUT)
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
        let out = self.diff_since_merge_base("--name-only", base, tip, dir)?;
        Ok(out
            .split(|b| *b == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .collect())
    }

    /// `changed_paths_since_merge_base` に、変わり方（`A` 追加・`D` 削除・`M` 変更など）を添えたもの。
    pub(crate) fn changes_since_merge_base(
        &self,
        base: &str,
        tip: &str,
        dir: &str,
    ) -> Result<Vec<(char, String)>> {
        let out = self.diff_since_merge_base("--name-status", base, tip, dir)?;
        let mut fields = out
            .split(|b| *b == 0)
            .filter(|f| !f.is_empty())
            .map(|f| String::from_utf8_lossy(f).into_owned());
        let mut changes = Vec::new();
        while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
            changes.push((status.chars().next().unwrap_or('M'), path));
        }
        Ok(changes)
    }

    /// 文書フォルダの名前に `*` や `[` があっても、パターンとして読まれないよう `--literal-pathspecs` で渡す。
    fn diff_since_merge_base(
        &self,
        format: &str,
        base: &str,
        tip: &str,
        dir: &str,
    ) -> Result<Vec<u8>> {
        let range = format!("{base}...{tip}");
        let mut args = vec![
            "--literal-pathspecs",
            "diff",
            "--no-ext-diff",
            "--no-renames",
            format,
            "-z",
            &range,
        ];
        if !dir.is_empty() {
            args.extend(["--", dir]);
        }
        self.run(&args)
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
            write_hook(&hook, &format!("#!/bin/sh\necho \"{msg}\" >&2\nexit 1\n"));
        }

        /// clone（`clone`）の pre-push フックを `body` にする。
        pub fn set_pre_push_hook(&self, body: &str) {
            let hook = self.clone.join(".git").join("hooks").join("pre-push");
            std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
            write_hook(&hook, body);
        }
    }

    /// フックのファイルを書き、Unix では実行できるようにする。
    fn write_hook(hook: &Path, body: &str) {
        std::fs::write(hook, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::{TestRepo, git as git_cmd};
    use super::*;

    #[cfg(windows)]
    #[test]
    fn background_command_without_console() {
        const PROBE: &str = "DOCS_PLUS_TEST_BACKGROUND_CONSOLE";
        if std::env::var_os(PROBE).is_some() {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn GetConsoleWindow() -> *mut std::ffi::c_void;
            }
            // SAFETY: 引数のない Win32 API。ハンドルは比較だけに使い、参照しない。
            assert!(unsafe { GetConsoleWindow() }.is_null());
            println!("no console window");
            return;
        }
        // 同じテストを子プロセスとして起動し、子自身がコンソールを持たないことを確かめる。
        let output = background_command(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "git::tests::background_command_without_console",
                "--nocapture",
            ])
            .env(PROBE, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}\n{stderr}");
        assert!(stdout.contains("no console window"), "{stdout}");
    }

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
        repo.set_pre_push_hook("#!/bin/sh\nsleep 20\n");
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
        assert!(is_timeout(&e));
        // フックが無ければ普通に通る
        std::fs::remove_file(repo.clone.join(".git").join("hooks").join("pre-push")).unwrap();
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

    #[test]
    fn push_failure_says_when_stderr_was_not_received() {
        // フックが起こしたプロセスが stderr を持ったまま残ると、git が失敗で終わっても stderr を読み終えられない
        let repo = TestRepo::new();
        repo.set_pre_push_hook("#!/bin/sh\nsleep 8 >&2 &\nexit 1\n");
        let git = Git::discover(&repo.clone).unwrap();
        let start = Instant::now();
        let e = git
            .push_with_timeout("origin", "HEAD:refs/heads/x", Duration::from_secs(30))
            .unwrap_err();
        assert!(
            e.message.contains("理由を受け取れませんでした"),
            "{}",
            e.message
        );
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn wait_failure_still_stops_the_child() {
        // try_wait が Err を返しても、子プロセスを残さない
        let repo = TestRepo::new();
        repo.set_pre_push_hook("#!/bin/sh\nsleep 20\n");
        let git = Git::discover(&repo.clone).unwrap();
        let mut c = git.command();
        c.args(["push", "--quiet", "origin", "HEAD:refs/heads/y"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        spawn_in_own_group(&mut c);
        let mut child = c.spawn().unwrap();
        let start = Instant::now();
        let e = wait_with_timeout(&mut child, "git push", Duration::from_secs(30), |_| {
            Err(std::io::Error::other("try_wait が失敗した"))
        })
        .unwrap_err();
        assert!(e.message.contains("try_wait が失敗した"), "{}", e.message);
        // 止めてあるので、すぐに終了の状態が取れる（20 秒のフックを待たない）
        assert!(child.try_wait().unwrap().is_some());
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
    }

    /// `pid` のプロセスがもう動いていないか（終わったか、ゾンビになって回収を待つだけか）。
    #[cfg(unix)]
    fn process_gone(pid: &str) -> bool {
        let out = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let stat = String::from_utf8_lossy(&out.stdout);
        let stat = stat.trim();
        stat.is_empty() || stat.starts_with('Z')
    }

    #[cfg(unix)]
    #[test]
    fn push_timeout_stops_hook_processes_on_unix() {
        // Unix では git push をプロセスグループの長にして、タイムアウトのときにグループごと止める。
        // フックのシェル（git の子）と、その子の sleep（孫）の両方が終わっていること
        let repo = TestRepo::new();
        let pids = repo.clone.join("hook-pids");
        repo.set_pre_push_hook(&format!(
            "#!/bin/sh\nsleep 20 &\necho \"$$ $!\" > '{}'\nwait\n",
            pids.display()
        ));
        let git = Git::discover(&repo.clone).unwrap();
        let e = git
            .push_with_timeout(
                "origin",
                "HEAD:refs/heads/slow",
                Duration::from_millis(1500),
            )
            .unwrap_err();
        assert!(e.message.contains("終わらなかった"), "{}", e.message);
        let text = std::fs::read_to_string(&pids).unwrap();
        let ids: Vec<&str> = text.split_whitespace().collect();
        assert_eq!(ids.len(), 2, "{text}");
        // SIGKILL は非同期に届くので、少しだけ待つ
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ids.iter().all(|p| process_gone(p)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        for p in &ids {
            assert!(process_gone(p), "pid {p} が残っている");
        }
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

    /// テスト用: `ls-tree` の行（`<mode> <type> <oid>\t<name>`）からツリーを作る。
    fn mktree_lines(git: &Git, lines: &[String]) -> String {
        let input = format!("{}\n", lines.join("\n"));
        let out = git
            .run_with(&["mktree"], Some(input.as_bytes()), &[])
            .unwrap();
        String::from_utf8_lossy(&out).trim().to_string()
    }

    /// テスト用: ツリーの中のファイル（モードとパス）。
    fn files_of(git: &Git, tree: &str) -> Vec<(String, String)> {
        git.ls_tree(tree, "")
            .unwrap()
            .into_iter()
            .map(|e| (e.mode, e.path))
            .collect()
    }

    /// 次の木を index を使わずに作る（Windows で使えない名前も入れられる）。
    /// README.md・run.sh（実行可能）・link（シンボリックリンク）・sub（サブモジュール）・
    /// documents/c.md・documents/con.md・documents/ops/{a.md, b.md, a:b.md}
    fn sample_tree(git: &Git) -> (String, String) {
        let blob = git.hash_object(b"x\n", true).unwrap();
        let commit = git.text(&["rev-parse", "HEAD"]).unwrap();
        let ops = mktree_lines(
            git,
            &[
                format!("100644 blob {blob}\ta.md"),
                format!("100644 blob {blob}\tb.md"),
                format!("100644 blob {blob}\ta:b.md"),
            ],
        );
        let documents = mktree_lines(
            git,
            &[
                format!("100644 blob {blob}\tc.md"),
                format!("100644 blob {blob}\tcon.md"),
                format!("040000 tree {ops}\tops"),
            ],
        );
        let root = mktree_lines(
            git,
            &[
                format!("100644 blob {blob}\tREADME.md"),
                format!("100755 blob {blob}\trun.sh"),
                format!("120000 blob {blob}\tlink"),
                format!("160000 commit {commit}\tsub"),
                format!("040000 tree {documents}\tdocuments"),
            ],
        );
        (root, blob)
    }

    #[test]
    fn edit_tree_adds_replaces_and_removes_paths_without_index() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        let (base, blob) = sample_tree(&git);
        let new = git.hash_object(b"new\n", true).unwrap();

        let tree = git
            .edit_tree(
                &base,
                &[
                    ("documents/new/deep/x.md", Some(&new)),
                    ("documents/ops/a.md", Some(&new)),
                    ("documents/con.md", None),
                ],
            )
            .unwrap();
        // 変えないエントリ（Windows で使えない名前・実行可能ファイル・シンボリックリンク・サブモジュール）は
        // モードも OID もそのまま残り、書いたファイルは 100644 になる。木の全体を比べる
        let entry = |mode: &str, oid: &str, path: &str| TreeEntry {
            mode: mode.into(),
            oid: oid.into(),
            path: path.into(),
        };
        let commit = git.text(&["rev-parse", "HEAD"]).unwrap();
        let mut expected = vec![
            entry("100644", &blob, "README.md"),
            entry("100644", &blob, "documents/c.md"),
            entry("100644", &new, "documents/new/deep/x.md"),
            entry("100644", &new, "documents/ops/a.md"),
            entry("100644", &blob, "documents/ops/a:b.md"),
            entry("100644", &blob, "documents/ops/b.md"),
            entry("120000", &blob, "link"),
            entry("100755", &blob, "run.sh"),
            entry("160000", &commit, "sub"),
        ];
        let mut actual = git.ls_tree(&tree, "").unwrap();
        expected.sort_by(|a, b| a.path.cmp(&b.path));
        actual.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(actual, expected);

        // 消して空になったフォルダは木から除く
        let tree = git
            .edit_tree(
                &base,
                &[
                    ("documents/ops/a.md", None),
                    ("documents/ops/b.md", None),
                    ("documents/ops/a:b.md", None),
                ],
            )
            .unwrap();
        // `ls-tree -r` は空のツリーを出さないので、フォルダそのもの（`documents` の直下）を見る
        let names = git
            .text(&["ls-tree", "--name-only", &format!("{tree}:documents")])
            .unwrap();
        assert_eq!(names.lines().collect::<Vec<_>>(), vec!["c.md", "con.md"]);
        assert!(
            git.top_level_names(&tree)
                .unwrap()
                .contains(&"documents".to_string())
        );

        // 無いパスの削除は何もしない（ファイルの下・フォルダそのものも）
        let same = git
            .edit_tree(
                &base,
                &[
                    ("documents/none/z.md", None),
                    ("documents/c.md/z.md", None),
                    ("documents/ops", None),
                ],
            )
            .unwrap();
        assert_eq!(same, base);

        // 全部消すと空のツリー
        let files = files_of(&git, &base);
        let all: Vec<(&str, Option<&str>)> =
            files.iter().map(|(_, p)| (p.as_str(), None)).collect();
        let empty = git.edit_tree(&base, &all).unwrap();
        assert_eq!(empty, git.mktree_blobs(&[]).unwrap());
    }

    /// Windows で使えない名前が無い木では、一時 index で作っていたとき（read-tree → update-index →
    /// write-tree）と同じツリーになる。SHA-1 と SHA-256 の両方で確かめる。
    #[test]
    fn edit_tree_matches_index_based_write() {
        for format in ["sha1", "sha256"] {
            edit_tree_matches_index_based_write_with(&TestRepo::with_object_format(format));
        }
    }

    fn edit_tree_matches_index_based_write_with(repo: &TestRepo) {
        repo.commit_files(
            &[
                ("documents/ops/oncall.md", "a\n"),
                ("documents/ops/b.md", "b\n"),
                ("documents/日本語/メモ.md", "c\n"),
                (".docs-plus/decisions/1.json", "{}\n"),
            ],
            "docs",
        );
        let git = Git::discover(&repo.clone).unwrap();
        let base = git.text(&["rev-parse", "HEAD^{tree}"]).unwrap();
        let new = git.hash_object(b"new\n", true).unwrap();
        let changes: Vec<(&str, Option<&str>)> = vec![
            ("documents/ops/oncall.md", Some(&new)),
            ("documents/ops/b.md", None),
            ("documents/日本語/新しい.md", Some(&new)),
            (".docs-plus/decisions/2.json", Some(&new)),
        ];

        let tmp = tempfile::tempdir().unwrap();
        let index = tmp.path().join("index");
        let env = [("GIT_INDEX_FILE", index.as_os_str())];
        git.run_with(&["read-tree", &base], None, &env).unwrap();
        for (path, blob) in &changes {
            match blob {
                Some(b) => git.run_with(
                    &[
                        "update-index",
                        "--add",
                        "--cacheinfo",
                        &format!("100644,{b},{path}"),
                    ],
                    None,
                    &env,
                ),
                None => git.run_with(&["update-index", "--force-remove", "--", path], None, &env),
            }
            .unwrap();
        }
        let expected = String::from_utf8_lossy(&git.run_with(&["write-tree"], None, &env).unwrap())
            .trim()
            .to_string();

        assert_eq!(git.edit_tree(&base, &changes).unwrap(), expected);
    }

    #[test]
    fn edit_tree_rejects_bad_paths_and_file_folder_conflicts() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        let (base, blob) = sample_tree(&git);
        for path in [
            "documents/git~1/a.md",
            "documents/GIT~1./a.md",
            "a/.git /b.md",
            "a//b.md",
            "/a.md",
            "a.md/",
            "../a.md",
            "a/./b.md",
            ".git/config",
            "a/.GIT/b.md",
            // HFS の別名（git が無視する見えない文字を挟んだもの）
            "documents/\u{200c}.git/a.md",
            "a/.g\u{200d}IT/b.md",
            "\u{feff}.git\u{206a}/x.md",
            "documents/\u{200c}git~1/a.md",
            "documents/git\u{200c}~1/a.md",
            "documents/GIT~1\u{feff}/a.md",
            // `\` の後ろ（git は `\` も区切りとみなす）
            "documents/a\\.git/b.md",
            "x\\GIT~1/a.md",
        ] {
            let e = git.edit_tree(&base, &[(path, Some(&blob))]).unwrap_err();
            assert_eq!(e.code, Code::InvalidArgument, "{path}: {e:?}");
            assert!(e.message.contains(&format!("{path:?}")), "{path}: {e:?}");
        }
        // `.git` の別名には、どの名前が当たったかと、次の手順を出す
        let e = git
            .edit_tree(&base, &[("documents/GIT~1./a.md", Some(&blob))])
            .unwrap_err();
        assert_eq!(
            e.message,
            "ツリーに入れられないパスです（\"GIT~1.\" は git が `.git` とみなす名前なので、フォルダ名・ファイル名に\
             使えません。名前を変えてください。既にある文書なら、delete してから別の名前で add してください）: \
             \"documents/GIT~1./a.md\""
        );
        // 形の崩れたパスは、消すときも断る
        for path in [
            "a//b.md", "/a.md", "a.md/", "../a.md", "a/./b.md", "a\0b.md",
        ] {
            let e = git.edit_tree(&base, &[(path, None)]).unwrap_err();
            assert_eq!(e.code, Code::InvalidArgument, "{path}: {e:?}");
            assert_eq!(
                e.message,
                format!(
                    "ツリーに入れられないパスです（空・`.`・`..` のフォルダ名・ファイル名と NUL 文字は使えません）: {path:?}"
                )
            );
        }
        // git が `.git` とみなさない名前や、Windows で使えないだけの名前は、今までどおり書ける
        for path in [
            "documents/git~2/a.md",
            "documents/git~10/a.md",
            "documents/git~1x/a.md",
            "documents/x.git/a.md",
            "documents/.gitx/a.md",
            "documents/.github/a.md",
            "documents/\u{200c}git/a.md",
            "documents/a\\b.md",
            "documents/aux.md",
            "documents/a:c.md",
        ] {
            assert!(
                git.edit_tree(&base, &[(path, Some(&blob))]).is_ok(),
                "{path}"
            );
        }
        // フォルダと同じ名前のファイル・ファイルの下のパス・同じ名前を両方として書く。
        // パスを変えれば直る誤りなので invalid_argument にし、メッセージには、どのパスを直せばよいか
        // 分かるよう、ルートからのパスを入れる
        for (changes, expected) in [
            (
                vec![("documents/ops", Some(blob.as_str()))],
                "documents/ops は既にフォルダなので、同じ名前のファイルは書けません。別のパスにしてください",
            ),
            (
                vec![("README.md/a.md", Some(blob.as_str()))],
                "README.md は既にファイルなので、その下の README.md/a.md は書けません。別のパスにしてください",
            ),
            (
                vec![("documents/ops/a.md/b/c.md", Some(blob.as_str()))],
                "documents/ops/a.md は既にファイルなので、その下の documents/ops/a.md/b/c.md は書けません。別のパスにしてください",
            ),
            (
                vec![("x", Some(blob.as_str())), ("x/a.md", Some(blob.as_str()))],
                "x と x/a.md を同時に変えると、x をファイルとフォルダの両方として扱うことになるため、書けません。別のパスにしてください",
            ),
            (
                vec![
                    ("documents/y", Some(blob.as_str())),
                    ("documents/y/a.md", Some(blob.as_str())),
                ],
                "documents/y と documents/y/a.md を同時に変えると、documents/y をファイルとフォルダの両方として扱うことになるため、書けません。別のパスにしてください",
            ),
        ] {
            let e = git.edit_tree(&base, &changes).unwrap_err();
            assert_eq!(e.code, Code::InvalidArgument, "{changes:?}: {e:?}");
            assert_eq!(e.message, expected, "{changes:?}");
        }
    }

    /// `mktree_blobs` は、渡した blob が手元にあるかを確かめる（記録の blob はどれもこの clone で
    /// `hash-object -w` したものなので、無ければ壊れている）。
    #[test]
    fn mktree_blobs_rejects_missing_blob() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        let missing = git.hash_object(b"never written\n", false).unwrap();
        let e = git.mktree_blobs(&[("a.json", &missing)]).unwrap_err();
        assert_eq!(e.code, Code::Git, "{e:?}");
    }

    /// `.git` とみなされる名前のフォルダがほかの手段で木に入っていても、その下の文書は消せる。
    /// 同じフォルダのほかのエントリはそのまま残る。
    #[test]
    fn edit_tree_removes_paths_under_dotgit_alias() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        let blob = git.hash_object(b"x\n", true).unwrap();
        let alias = mktree_lines(
            &git,
            &[
                format!("100644 blob {blob}\tx.md"),
                format!("100644 blob {blob}\ty.md"),
            ],
        );
        let base = mktree_lines(
            &git,
            &[
                format!("100644 blob {blob}\tREADME.md"),
                format!("040000 tree {alias}\tgit~1"),
            ],
        );
        let tree = git.edit_tree(&base, &[("git~1/x.md", None)]).unwrap();
        let paths: Vec<String> = files_of(&git, &tree).into_iter().map(|(_, p)| p).collect();
        assert_eq!(
            paths,
            vec!["README.md".to_string(), "git~1/y.md".to_string()]
        );
        let tree = git
            .edit_tree(&tree, &[("git~1/y.md", None), ("README.md", None)])
            .unwrap();
        assert_eq!(tree, git.mktree_blobs(&[]).unwrap());
    }

    /// blob を持たない部分 clone（`--filter=blob:none`）で、fetch しただけの公開ブランチの blob が手元に
    /// 無くても書ける（変えないエントリの blob は取りに行かない）。
    #[test]
    fn edit_tree_works_in_blobless_partial_clone() {
        let repo = TestRepo::new();
        git_cmd(&repo.origin, &["config", "uploadpack.allowFilter", "true"]);
        let origin = repo.origin.to_str().unwrap().replace('\\', "/");
        let url = if origin.starts_with('/') {
            format!("file://{origin}")
        } else {
            format!("file:///{origin}")
        };
        let partial = repo._tmp.path().join("partial");
        git_cmd(
            repo._tmp.path(),
            &[
                "clone",
                "-q",
                "--filter=blob:none",
                &url,
                partial.to_str().unwrap(),
            ],
        );
        // clone の後で公開ブランチが進む（ルートのファイルも変わる）
        repo.commit_files(
            &[("README.md", "# changed\n"), ("documents/a.md", "a\n")],
            "upstream",
        );
        git_cmd(&partial, &["fetch", "-q", "origin"]);
        let missing = git_cmd(
            &partial,
            &["rev-list", "--objects", "--missing=print", "origin/main"],
        );
        assert!(missing.lines().any(|l| l.starts_with('?')), "{missing}");

        let git = Git::discover(&partial).unwrap();
        let base = git.text(&["rev-parse", "origin/main^{tree}"]).unwrap();
        let new = git.hash_object(b"new\n", true).unwrap();
        let tree = git
            .edit_tree(&base, &[("documents/b.md", Some(&new))])
            .unwrap();
        let paths: Vec<String> = git
            .ls_tree(&tree, "")
            .unwrap()
            .into_iter()
            .map(|e| e.path)
            .collect();
        assert_eq!(paths, vec!["README.md", "documents/a.md", "documents/b.md"]);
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
    fn tree_with_file_keeps_names_invalid_on_windows() {
        // Linux や macOS の人は `aux.md` のような名前を main に入れられる。Windows でもツリーを作れること
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        let blob = git.hash_object(b"x", true).unwrap();
        let docs = git.mktree_blobs(&[("aux.md", &blob)]).unwrap();
        let root_input = format!("040000 tree {docs}\tdocuments\n");
        let root = git
            .run_with(&["mktree"], Some(root_input.as_bytes()), &[])
            .unwrap();
        let root = String::from_utf8_lossy(&root).trim().to_string();
        let base = git.commit_tree(&root, &[], "aux", true).unwrap();
        let tmp = repo.clone.join(".git").join("tmp-index-aux");
        let tree = git
            .tree_with_file(&base, ".docs-plus/analytics/me.json", &blob, &tmp)
            .unwrap();
        let names = git.text(&["ls-tree", "-r", "--name-only", &tree]).unwrap();
        let names: Vec<&str> = names.lines().collect();
        assert_eq!(
            names,
            vec![".docs-plus/analytics/me.json", "documents/aux.md"]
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

    #[test]
    fn batch_ssh_command_keeps_the_users_command() {
        // 何も指定が無ければ既定の ssh
        assert_eq!(
            batch_ssh_command(None, None, false).as_deref(),
            Some("ssh -o BatchMode=yes")
        );
        // 環境変数が設定より優先され、元のコマンドは壊れない
        assert_eq!(
            batch_ssh_command(Some("ssh -i /k/id -p 2222"), Some("ssh -i /other"), false)
                .as_deref(),
            Some("ssh -i /k/id -p 2222 -o BatchMode=yes")
        );
        assert_eq!(
            batch_ssh_command(
                None,
                Some("C:/Windows/System32/OpenSSH/ssh.exe -F cfg"),
                false
            )
            .as_deref(),
            Some("C:/Windows/System32/OpenSSH/ssh.exe -F cfg -o BatchMode=yes")
        );
        assert_eq!(
            batch_ssh_command(
                None,
                Some("\"C:\\Program Files\\Git\\usr\\bin\\ssh.exe\" -v"),
                false
            )
            .as_deref(),
            Some("\"C:\\Program Files\\Git\\usr\\bin\\ssh.exe\" -v -o BatchMode=yes")
        );
        // 鍵のパスなどに語が入っているだけなら、オプションは足す
        assert_eq!(
            batch_ssh_command(None, Some("ssh -i ~/.ssh/batchmode_key"), false).as_deref(),
            Some("ssh -i ~/.ssh/batchmode_key -o BatchMode=yes")
        );
    }

    #[test]
    fn batch_ssh_command_leaves_other_programs_alone() {
        // GIT_SSH（プログラムの指定）だけの人は、上書きしない
        assert_eq!(batch_ssh_command(None, None, true), None);
        // ssh 以外のプログラムは `-o` を知らないかもしれない
        assert_eq!(batch_ssh_command(Some("plink -batch"), None, false), None);
        assert_eq!(
            batch_ssh_command(None, Some("C:/x/SSH.EXE -v"), false).as_deref(),
            Some("C:/x/SSH.EXE -v -o BatchMode=yes")
        );
        assert_eq!(batch_ssh_command(None, Some("my-ssh-wrapper"), false), None);
        // 利用者が BatchMode を自分で決めていれば触らない
        assert_eq!(
            batch_ssh_command(Some("ssh -o BatchMode=no"), None, false),
            None
        );
        assert_eq!(
            batch_ssh_command(None, Some("ssh -obatchmode=no"), false),
            None
        );
    }

    #[test]
    fn auth_hint_is_added_only_for_auth_failures() {
        let hinted = with_auth_hint("git@host: Permission denied (publickey).".to_string());
        assert!(hinted.contains("ssh-add"), "{hinted}");
        assert!(hinted.contains("ホストの鍵"), "{hinted}");
        assert!(with_auth_hint("Permission denied (password).".to_string()).contains("鍵認証"));
        // フックやブランチ保護の「権限がない」は ssh の認証ではないので、案内を足さない
        let protected = "remote: Permission denied (protected branch)".to_string();
        assert_eq!(with_auth_hint(protected.clone()), protected);
        assert!(hinted.contains("Permission denied"), "{hinted}");
        let plain = "remote: hook declined".to_string();
        assert_eq!(with_auth_hint(plain.clone()), plain);
    }

    /// 偽の ssh（引数を記録して失敗する）を `core.sshCommand` に設定し、push と取り込みが
    /// `-o BatchMode=yes` を付けて呼ぶことを確かめる（`sh` のスクリプトを使う。Windows では Git for Windows の sh で動く）。
    #[test]
    fn push_runs_ssh_without_prompting() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        let script = repo._tmp.path().join("bin").join("ssh");
        let log = repo._tmp.path().join("ssh-args.log");
        std::fs::create_dir_all(script.parent().unwrap()).unwrap();
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$@\" >> '{}'\necho 'git@example.com: Permission denied (publickey).' >&2\nexit 255\n",
                log.display().to_string().replace('\\', "/")
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        git.text(&[
            "config",
            "core.sshCommand",
            &script.to_str().unwrap().replace('\\', "/"),
        ])
        .unwrap();
        git.text(&["remote", "set-url", "origin", "ssh://git@example.com/x.git"])
            .unwrap();
        let head = git.text(&["rev-parse", "HEAD"]).unwrap();

        let started = std::time::Instant::now();
        // 手元の環境変数 GIT_SSH_COMMAND・GIT_SSH に左右されないよう、「設定なし」を渡す
        let none = SshEnv::none();
        let refspec = format!("{head}:refs/heads/other");
        let err = git
            .run_network_with(
                &["push", "--quiet", "origin", &refspec],
                PUSH_TIMEOUT,
                &none,
            )
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(err.to_string().contains("ssh-add"), "{err}");
        git.run_network_with(
            &[
                "fetch",
                "--quiet",
                "origin",
                "+refs/heads/main:refs/docs-plus-test/main",
            ],
            PUSH_TIMEOUT,
            &none,
        )
        .unwrap_err();
        let args = std::fs::read_to_string(&log).unwrap();
        // git が variant を調べる `-G` の呼び出しは除き、実際の接続（push と fetch）だけを見る
        let connects: Vec<&str> = args.lines().filter(|l| l.contains("git-")).collect();
        assert!(
            connects.len() >= 2 && connects.iter().all(|l| l.contains("-o BatchMode=yes")),
            "{args}"
        );
    }
}
