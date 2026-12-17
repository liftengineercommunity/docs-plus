//! 結合テストの共通部品。一時ディレクトリに git リポジトリを作り、ビルドした docs-plus を実行する。
//! 利用者の git の設定（グローバル・システム）を読ませず、どの環境でも同じ結果にする。
#![allow(dead_code)] // テストのファイルごとに使う部品が違う（無いと clippy -D warnings で落ちる）

use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Sandbox {
    tmp: tempfile::TempDir,
    /// 作業フォルダ（docs-plus はここで実行する）
    pub work: PathBuf,
}

/// docs-plus を実行した結果。
pub struct Run {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Sandbox {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::write(tmp.path().join("gitconfig"), "").unwrap();
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        Self { tmp, work }
    }

    /// 利用者の git の設定を読ませない環境を渡す。
    fn isolate<'a>(&self, cmd: &'a mut Command) -> &'a mut Command {
        cmd.env("GIT_CONFIG_GLOBAL", self.tmp.path().join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", self.tmp.path())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
    }

    fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(dir).args(args);
        self.isolate(&mut cmd);
        let out = cmd.output().expect("git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// git のリポジトリではないフォルダ（tmp/work を作るだけ）。
    pub fn plain_dir() -> Self {
        Self::new()
    }

    /// `git init -b <branch>` しただけのリポジトリ（コミット 0 件・origin なし）。
    pub fn repo(branch: &str) -> Self {
        let s = Self::new();
        s.git_in(s.tmp.path(), &["init", "-q", "-b", branch, "work"]);
        for (k, v) in [
            ("user.name", "Test User"),
            ("user.email", "test@example.com"),
            ("commit.gpgsign", "false"),
        ] {
            s.git(&["config", k, v]);
        }
        s
    }

    /// 作業フォルダで git を実行する。失敗したら stderr を付けて panic。
    pub fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.work, args)
    }

    /// 作業フォルダにファイルを書く（親フォルダも作る）。
    pub fn write(&self, rel: &str, content: &str) {
        let p = self.work.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    /// 作業フォルダのファイルを読む（無ければ None）。
    pub fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.work.join(rel)).ok()
    }

    /// `git add -A` して commit する。
    pub fn commit(&self, msg: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", msg]);
    }

    /// tmp/origin.git に bare の origin を作り、origin/HEAD をそのブランチに向ける。先に commit しておく。
    pub fn add_origin(&self, branch: &str) {
        let origin = self.tmp.path().join("origin.git");
        self.git_in(
            self.tmp.path(),
            &["init", "-q", "--bare", "-b", branch, "origin.git"],
        );
        self.git(&["remote", "add", "origin", origin.to_str().unwrap()]);
        self.git(&["push", "-q", "-u", "origin", branch]);
        self.git(&["remote", "set-head", "origin", branch]);
    }

    /// ビルドした docs-plus を、作業フォルダを current_dir にして実行する。
    pub fn docs_plus(&self, args: &[&str]) -> Run {
        self.docs_plus_with_env(args, &[])
    }

    /// `docs_plus` に環境変数を足して実行する（git に渡る。git のテスト用の変数で失敗を起こすときに使う）。
    pub fn docs_plus_with_env(&self, args: &[&str], envs: &[(&str, &str)]) -> Run {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_docs-plus"));
        cmd.args(args).current_dir(&self.work);
        self.isolate(&mut cmd);
        cmd.envs(envs.iter().copied());
        let out = cmd.output().expect("docs-plus");
        Run {
            code: out.status.code(),
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }
}

/// その行（前後の空白を除いて一致）が何回あるか。CRLF でも数えられる。
pub fn count_lines(text: &str, line: &str) -> usize {
    text.lines().filter(|l| l.trim() == line).count()
}
