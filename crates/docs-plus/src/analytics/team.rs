//! main にある全員分の記録の読み込み（#32）。
//!
//! `ANALYTICS_DIR` 直下の `*.json` だけを読む。利用者はファイル名（拡張子を除く）で決め、
//! 中の `user` は見ない。壊れた JSON・未知の schema のファイルはその人だけ飛ばして警告にする。

use crate::error::Result;
use crate::git::Git;

use super::ANALYTICS_DIR;
use super::log::UserLog;

/// 全員分の記録。
#[derive(Debug, Clone, Default)]
pub struct TeamLogs {
    /// `ANALYTICS_DIR` のツリー ID（フォルダが無ければ None）。変わったかどうかの目印に使う。
    pub tree: Option<String>,
    /// （利用者名（ファイル名から拡張子を除いたもの）, 記録）。ファイル名順。
    pub logs: Vec<(String, UserLog)>,
    /// 読めなかった人についての警告（1 人 1 行）
    pub warnings: Vec<String>,
}

/// `commit` の `ANALYTICS_DIR` 直下にある `*.json` を全部読む。
/// フォルダが無ければ空。git の失敗は「無い」と取り違えず Err にする。
pub fn read_team(git: &Git, commit: &str) -> Result<TeamLogs> {
    let tree = git.object_at(commit, ANALYTICS_DIR);
    let prefix = format!("{ANALYTICS_DIR}/");
    let mut files: Vec<(String, String)> = git
        .ls_tree(commit, ANALYTICS_DIR)?
        .into_iter()
        .filter(|e| e.is_file())
        .filter_map(|e| {
            let name = e.path.strip_prefix(&prefix)?;
            // 直下だけ（サブフォルダの中は読まない）
            if name.contains('/') {
                return None;
            }
            let user = name.strip_suffix(".json").filter(|u| !u.is_empty())?;
            Some((user.to_string(), e.oid))
        })
        .collect();
    files.sort();
    let oids: Vec<String> = files.iter().map(|(_, o)| o.clone()).collect();
    let blobs = git.read_blobs(&oids)?;

    let mut out = TeamLogs {
        tree,
        ..TeamLogs::default()
    };
    for (user, oid) in files {
        let Some(bytes) = blobs.get(&oid) else {
            out.warnings.push(format!(
                "{user}.json の中身（{oid}）を読めないため、main にある {user} の記録は使いません"
            ));
            continue;
        };
        match UserLog::parse(bytes) {
            Ok(log) => out.logs.push((user, log)),
            Err(e) => out.warnings.push(format!(
                "{user}.json を読めないため、main にある {user} の記録は使いません（{e}）"
            )),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::{Actor, Event};
    use crate::git::testutil::TestRepo;

    fn alice() -> String {
        let mut l = UserLog::new("alice");
        l.add(
            "2026-12-10",
            Actor::Human,
            &Event::Open {
                path: "ops/release.md".into(),
            },
        );
        l.to_json()
    }

    fn put(repo: &TestRepo, files: &[(&str, &str)]) {
        repo.commit_files(files, "analytics");
    }

    fn git_of(repo: &TestRepo) -> Git {
        Git::discover(&repo.clone).unwrap()
    }

    #[test]
    fn reads_only_valid_top_level_json() {
        let repo = TestRepo::new();
        let a = alice();
        put(
            &repo,
            &[
                (".docs-plus/analytics/alice.json", &a),
                (".docs-plus/analytics/bob.json", "{ broken"),
                (".docs-plus/analytics/carol.json", "{\"schema\": 2}"),
                (".docs-plus/analytics/sub/dave.json", &a),
                (".docs-plus/analytics/notes.txt", "memo"),
            ],
        );
        let git = git_of(&repo);
        let head = git.resolve_commit("origin/main").unwrap();
        let team = read_team(&git, &head).unwrap();
        let names: Vec<&str> = team.logs.iter().map(|(u, _)| u.as_str()).collect();
        assert_eq!(names, ["alice"]);
        assert_eq!(team.warnings.len(), 2, "{:?}", team.warnings);
        assert!(team.warnings.iter().any(|w| w.contains("bob")));
        assert!(team.warnings.iter().any(|w| w.contains("carol")));
        assert!(!team.warnings.iter().any(|w| w.contains("dave")));
        assert_eq!(team.tree, git.object_at(&head, ANALYTICS_DIR));
        assert!(team.tree.is_some());
    }

    #[test]
    fn user_comes_from_file_name_not_content() {
        let repo = TestRepo::new();
        put(&repo, &[(".docs-plus/analytics/zed.json", &alice())]);
        let git = git_of(&repo);
        let head = git.resolve_commit("origin/main").unwrap();
        let team = read_team(&git, &head).unwrap();
        assert_eq!(team.logs[0].0, "zed");
    }

    #[test]
    fn missing_folder_gives_empty() {
        let repo = TestRepo::new();
        let git = git_of(&repo);
        let head = git.resolve_commit("origin/main").unwrap();
        let team = read_team(&git, &head).unwrap();
        assert!(team.tree.is_none());
        assert!(team.logs.is_empty());
        assert!(team.warnings.is_empty());
    }

    #[test]
    fn git_failure_is_err_not_empty() {
        let repo = TestRepo::new();
        let git = git_of(&repo);
        assert!(read_team(&git, "no-such-rev").is_err());
    }

    #[test]
    fn object_at_returns_tree_id_or_none() {
        let repo = TestRepo::new();
        put(&repo, &[(".docs-plus/analytics/alice.json", &alice())]);
        let git = git_of(&repo);
        let tree = git.object_at("origin/main", ANALYTICS_DIR).unwrap();
        let expect = crate::git::testutil::git(
            &repo.clone,
            &["rev-parse", "origin/main:.docs-plus/analytics"],
        );
        assert_eq!(tree, expect);
        assert_eq!(git.object_at("origin/main", "none/dir"), None);
        assert_eq!(git.object_at("no-such-ref", ANALYTICS_DIR), None);
    }

    #[test]
    fn tree_at_separates_missing_from_git_failure() {
        let repo = TestRepo::new();
        put(&repo, &[(".docs-plus/analytics/alice.json", &alice())]);
        let git = git_of(&repo);
        let r = "refs/remotes/origin/main";
        assert_eq!(
            git.tree_at(r, ANALYTICS_DIR).unwrap(),
            git.object_at(r, ANALYTICS_DIR)
        );
        assert!(git.tree_at(r, ANALYTICS_DIR).unwrap().is_some());
        // 本当に無いときだけ None
        assert_eq!(git.tree_at(r, "none/dir").unwrap(), None);
        assert_eq!(
            git.tree_at("refs/remotes/origin/no-such", ANALYTICS_DIR)
                .unwrap(),
            None
        );
        // ツリーのオブジェクトが壊れている（git の失敗）ときは None ではなく Err
        crate::git::testutil::delete_root_tree_object(&repo.clone, r);
        assert!(git.tree_at(r, ANALYTICS_DIR).is_err());
    }
}
