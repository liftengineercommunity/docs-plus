//! ローカル orphan ブランチ（`LOCAL_REF`）の読み書き。配管コマンドだけを使い、
//! 作業ツリー・index・HEAD には触らない。ツリーにはトップレベルのファイルだけを置く。

use crate::error::{Error, Result};
use crate::git::Git;
use crate::write::user_slug;

use super::LOCAL_REF;
use super::log::UserLog;

/// ローカルの記録と、読んだ時点のブランチの先頭（まだ無ければ None）。
#[derive(Debug, Clone)]
pub struct LocalLog {
    pub tip: Option<String>,
    pub log: UserLog,
}

/// 利用者のファイル名（`<slug>.json`）。
pub fn user_file(user: &str) -> String {
    format!("{}.json", user_slug(user))
}

const BROKEN_HINT: &str = "`git branch -D docs-plus-analytics` で作り直せます";

fn broken_message(detail: &str) -> String {
    format!(
        "ローカルの記録を読めません（{detail}）。{BROKEN_HINT}（push 済みの分は main に残っています）"
    )
}

/// `read_local` の Err が「記録そのものが壊れている（作り直すまで読めない）」ものか。
/// git の一時的な失敗（ロック・I/O）は false。
pub fn is_broken_log_error(e: &Error) -> bool {
    e.message.contains(BROKEN_HINT)
}

/// ローカルの記録を読む。ブランチや自分のファイルが無ければ空の記録（ブランチが無ければ tip=None）。
/// JSON が壊れている・未知の schema なら Err。
pub fn read_local(git: &Git, user: &str) -> Result<LocalLog> {
    let slug = user_slug(user);
    let Some(tip) = git.resolve_commit(LOCAL_REF) else {
        return Ok(LocalLog {
            tip: None,
            log: UserLog::new(&slug),
        });
    };
    let file = user_file(user);
    // ls-tree の失敗は「ファイルが無い」ではない（空の記録で上書きしないよう Err で返す）。
    let oid = git
        .ls_tree(&tip, &file)?
        .into_iter()
        .find(|e| e.path == file && e.is_file())
        .map(|e| e.oid);
    let Some(oid) = oid else {
        return Ok(LocalLog {
            tip: Some(tip),
            log: UserLog::new(&slug),
        });
    };
    let blobs = git.read_blobs(std::slice::from_ref(&oid))?;
    let bytes = blobs
        .get(&oid)
        .ok_or_else(|| Error::internal(broken_message("blob が見つかりません")))?;
    let log = UserLog::parse(bytes).map_err(|e| Error::internal(broken_message(&e.to_string())))?;
    Ok(LocalLog {
        tip: Some(tip),
        log,
    })
}

/// 自分のファイルを差し替えた新しいコミットを作り、ブランチを進める。戻り値は新しい先頭。
/// `prev_tip` は読んだときの先頭（None は「まだ無い」）。食い違えば `update_ref` が失敗する。
pub fn write_local(
    git: &Git,
    user: &str,
    prev_tip: Option<&str>,
    log: &UserLog,
    message: &str,
) -> Result<String> {
    let file = user_file(user);
    let mine = git.hash_object(log.to_json().as_bytes(), true)?;

    // 自分以外のトップレベルのファイルは残す。
    let mut kept: Vec<(String, String)> = Vec::new();
    if let Some(tip) = prev_tip {
        for e in git.ls_tree(tip, "")? {
            if e.is_file() && !e.path.contains('/') && e.path != file {
                kept.push((e.path, e.oid));
            }
        }
    }
    let mut files: Vec<(&str, &str)> = kept.iter().map(|(n, o)| (n.as_str(), o.as_str())).collect();
    files.push((file.as_str(), mine.as_str()));

    let tree = git.mktree_blobs(&files)?;
    let parents: Vec<&str> = prev_tip.into_iter().collect();
    let commit = git.commit_tree(&tree, &parents, message, true)?;
    git.update_ref(LOCAL_REF, &commit, prev_tip, "docs+ analytics")?;
    Ok(commit)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::analytics::{Actor, Event};
    use crate::git::testutil::{TestRepo, git as run_git};

    fn sample(user: &str) -> UserLog {
        let mut log = UserLog::new(user);
        log.add(
            "2026-12-09",
            Actor::Ai,
            &Event::Open {
                path: "ops/release.md".into(),
            },
        );
        log
    }

    fn merge_base_fails(repo: &TestRepo) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&repo.clone)
            .args(["merge-base", "main", "docs-plus-analytics"])
            .output()
            .map(|o| !o.status.success())
            .unwrap()
    }

    fn roundtrip_and_orphan(format: &str) {
        let repo = TestRepo::with_object_format(format);
        let git = Git::discover(&repo.clone).unwrap();
        let head = run_git(&repo.clone, &["rev-parse", "HEAD"]);
        let branch = run_git(&repo.clone, &["rev-parse", "--abbrev-ref", "HEAD"]);
        let status = run_git(&repo.clone, &["status", "--porcelain"]);

        // 何も無い
        let empty = read_local(&git, "Test User").unwrap();
        assert!(empty.tip.is_none());
        assert_eq!(empty.log, UserLog::new("Test-User"));

        // 1 回目は親なし
        let log = sample("Test-User");
        let c1 = write_local(&git, "Test User", None, &log, "first").unwrap();
        let back = read_local(&git, "Test User").unwrap();
        assert_eq!(back.tip.as_deref(), Some(c1.as_str()));
        assert_eq!(back.log, log);
        assert!(merge_base_fails(&repo), "orphan であること");
        let parents = run_git(&repo.clone, &["rev-list", "--parents", "-n1", &c1]);
        assert_eq!(
            parents.split_whitespace().count(),
            1,
            "最初のコミットに親なし"
        );

        // 2 回目は前の先頭が親
        let mut log2 = log.clone();
        log2.add(
            "2026-12-10",
            Actor::Human,
            &Event::Open {
                path: "a.md".into(),
            },
        );
        let c2 = write_local(&git, "Test User", Some(&c1), &log2, "second").unwrap();
        let parents = run_git(&repo.clone, &["rev-list", "--parents", "-n1", &c2]);
        assert_eq!(parents.split_whitespace().nth(1), Some(c1.as_str()));
        assert_eq!(read_local(&git, "Test User").unwrap().log, log2);

        // トップレベルのファイルだけ
        let names = run_git(&repo.clone, &["ls-tree", "-r", "--name-only", &c2]);
        assert_eq!(names, "Test-User.json");

        // 作業ツリー・index・HEAD 不変
        assert_eq!(run_git(&repo.clone, &["rev-parse", "HEAD"]), head);
        assert_eq!(
            run_git(&repo.clone, &["rev-parse", "--abbrev-ref", "HEAD"]),
            branch
        );
        assert_eq!(run_git(&repo.clone, &["status", "--porcelain"]), status);
        assert_eq!(
            run_git(&repo.clone, &["diff", "--cached", "--name-only"]),
            ""
        );
    }

    #[test]
    fn writes_reads_and_is_orphan_sha1() {
        roundtrip_and_orphan("sha1");
    }

    #[test]
    fn writes_reads_and_is_orphan_sha256() {
        roundtrip_and_orphan("sha256");
    }

    #[test]
    fn keeps_other_users_files() {
        let repo = TestRepo::with_object_format("sha256");
        let git = Git::discover(&repo.clone).unwrap();
        let alice = sample("alice");
        let c1 = write_local(&git, "alice", None, &alice, "alice").unwrap();
        let bob = sample("bob");
        let c2 = write_local(&git, "bob", Some(&c1), &bob, "bob").unwrap();
        let names = run_git(&repo.clone, &["ls-tree", "-r", "--name-only", &c2]);
        assert_eq!(names, "alice.json\nbob.json");
        assert_eq!(read_local(&git, "alice").unwrap().log, alice);
        assert_eq!(read_local(&git, "bob").unwrap().log, bob);
        // bob を更新しても alice は残る
        let mut bob2 = bob.clone();
        bob2.add(
            "2026-12-11",
            Actor::Ai,
            &Event::Open {
                path: "x.md".into(),
            },
        );
        write_local(&git, "bob", Some(&c2), &bob2, "bob2").unwrap();
        assert_eq!(read_local(&git, "alice").unwrap().log, alice);
        assert_eq!(read_local(&git, "bob").unwrap().log, bob2);
    }

    #[test]
    fn missing_own_file_gives_empty_log_with_tip() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        let c1 = write_local(&git, "alice", None, &sample("alice"), "alice").unwrap();
        let r = read_local(&git, "bob").unwrap();
        assert_eq!(r.tip.as_deref(), Some(c1.as_str()));
        assert_eq!(r.log, UserLog::new("bob"));
    }

    #[test]
    fn stale_prev_tip_fails() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        let c1 = write_local(&git, "alice", None, &sample("alice"), "1").unwrap();
        write_local(&git, "alice", Some(&c1), &sample("alice"), "2").unwrap();
        assert!(write_local(&git, "alice", Some(&c1), &sample("alice"), "3").is_err());
        assert!(write_local(&git, "alice", None, &sample("alice"), "4").is_err());
    }

    fn write_raw(git: &Git, user: &str, content: &[u8]) {
        let blob = git.hash_object(content, true).unwrap();
        let tree = git
            .mktree_blobs(&[(user_file(user).as_str(), blob.as_str())])
            .unwrap();
        let c = git.commit_tree(&tree, &[], "raw", true).unwrap();
        git.update_ref(LOCAL_REF, &c, None, "test").unwrap();
    }

    #[test]
    fn broken_json_is_err() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        write_raw(&git, "alice", b"{ not json");
        let e = read_local(&git, "alice").unwrap_err();
        assert_eq!(e.code, crate::error::Code::Internal);
        assert!(e.message.contains("git branch -D docs-plus-analytics"));
    }

    #[test]
    fn unknown_schema_is_err() {
        for (i, body) in [r#"{"schema":2,"days":{}}"#, r#"{"days":{}}"#]
            .iter()
            .enumerate()
        {
            let repo = TestRepo::new();
            let git = Git::discover(&repo.clone).unwrap();
            write_raw(&git, "alice", body.as_bytes());
            assert!(read_local(&git, "alice").is_err(), "ケース {i}");
        }
    }

    #[test]
    fn ls_tree_failure_is_err_not_empty_log() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        let c1 = write_local(&git, "alice", None, &sample("alice"), "1").unwrap();
        break_tree(&repo, &c1);
        let e = read_local(&git, "alice").unwrap_err();
        assert!(!is_broken_log_error(&e), "{}", e.message);
        // 空の記録で上書きしない
        assert!(read_local(&git, "bob").is_err());
        assert_eq!(
            run_git(&repo.clone, &["rev-parse", LOCAL_REF]),
            c1,
            "先頭は動かない"
        );
    }

    /// コミットの木のオブジェクトを消して、ls-tree を失敗させる（コミット自体は解決できる）。
    pub(crate) fn break_tree(repo: &TestRepo, commit: &str) {
        let tree = run_git(&repo.clone, &["rev-parse", &format!("{commit}^{{tree}}")]);
        let path = repo
            .clone
            .join(".git/objects")
            .join(&tree[..2])
            .join(&tree[2..]);
        let mut perm = std::fs::metadata(&path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&path, perm).unwrap();
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn broken_json_error_is_marked_broken() {
        let repo = TestRepo::new();
        let git = Git::discover(&repo.clone).unwrap();
        write_raw(&git, "alice", b"{ not json");
        let e = read_local(&git, "alice").unwrap_err();
        assert!(is_broken_log_error(&e));
    }

    #[test]
    fn user_file_uses_slug() {
        assert_eq!(user_file("Moto Chi/寺"), "Moto-Chi.json");
        assert_eq!(user_file("寺"), "user.json");
        // 書き込みブランチの名前空間と同じく、Windows の予約名を避ける（#66）
        assert_eq!(user_file("con"), "con_.json");
        assert_eq!(user_file("Aux.Team"), "Aux_.Team.json");
        assert_eq!(user_file("com1"), "com1_.json");
        assert_eq!(user_file("NUL"), "NUL_.json");
        // COM0 も文書のパスと同じく予約名として避ける（#99）。`push_inner` はこの結果が予約名に
        // ならないことを前提にしている
        assert_eq!(user_file("com0"), "com0_.json");
    }
}
