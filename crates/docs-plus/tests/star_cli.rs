//! `docs+ star`・`unstar`・`stars`（issue #23 のシナリオ）。

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::Value;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// `ops/oncall.md` が公開ブランチ（main）にあるリポジトリ。
fn repo_with_oncall() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    git(tmp.path(), &["init", "-q", "-b", "main", "work"]);
    for (k, v) in [
        ("user.name", "Test User"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        git(&work, &["config", k, v]);
    }
    let doc = work.join("documents/ops/oncall.md");
    std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
    std::fs::write(
        &doc,
        "---\ntitle: 当番\ntags: [ops]\nsummary: 夜間の当番\n---\n夜間\n",
    )
    .unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "docs"]);
    (tmp, work)
}

fn docs_plus(repo: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_docs-plus"))
        .arg("--repo")
        .arg(repo)
        .args(args)
        .output()
        .unwrap()
}

fn json(repo: &Path, args: &[&str]) -> Value {
    let out = docs_plus(repo, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn starred_paths(repo: &Path) -> Vec<String> {
    json(repo, &["stars", "--json"])["result"]["stars"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["path"].as_str().unwrap().to_string())
        .collect()
}

/// シナリオ: 文書にスターを付けて、一覧で見る
#[test]
fn star_then_list() {
    // 前提: ops/oncall.md が公開ブランチにある
    let (_tmp, repo) = repo_with_oncall();
    // もし: docs+ star ops/oncall.md を実行し、続けて docs+ stars を実行する
    let out = docs_plus(&repo, &["star", "ops/oncall.md"]);
    assert!(out.status.success());
    let v = json(&repo, &["stars", "--json"]);
    // ならば: 一覧に ops/oncall.md が付けた時刻つきで出る
    let stars = v["result"]["stars"].as_array().unwrap();
    assert_eq!(stars.len(), 1);
    assert_eq!(stars[0]["path"], "ops/oncall.md");
    assert!(stars[0]["starred_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(stars[0]["doc"]["title"], "当番");

    // 人間向けの表示にも出る
    let out = docs_plus(&repo, &["stars"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("ops/oncall.md"), "{text}");
    assert!(
        text.contains(stars[0]["starred_at"].as_str().unwrap()),
        "{text}"
    );
}

/// シナリオ: スターを外す
#[test]
fn unstar_removes_it_from_the_list() {
    // 前提: ops/oncall.md にスターが付いている
    let (_tmp, repo) = repo_with_oncall();
    json(&repo, &["star", "ops/oncall.md", "--json"]);
    assert_eq!(starred_paths(&repo), vec!["ops/oncall.md"]);
    // もし: docs+ unstar ops/oncall.md を実行し、続けて docs+ stars を実行する
    let v = json(&repo, &["unstar", "ops/oncall.md", "--json"]);
    assert_eq!(v["result"]["removed"], true);
    // ならば: 一覧に ops/oncall.md が出ない
    assert!(starred_paths(&repo).is_empty());
}

/// シナリオ: 無い文書にはスターを付けられない
#[test]
fn cannot_star_a_missing_document() {
    // 前提: nothing.md という文書は無い
    let (_tmp, repo) = repo_with_oncall();
    // もし: docs+ star nothing.md を実行する
    let out = docs_plus(&repo, &["star", "nothing.md"]);
    // ならば: 文書が見つからないというエラーになり、スターは増えない
    assert!(!out.status.success());
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("文書が見つかりません: nothing.md"), "{err}");
    assert!(starred_paths(&repo).is_empty());
}

#[test]
fn starring_twice_keeps_the_first_time() {
    let (_tmp, repo) = repo_with_oncall();
    let first = json(&repo, &["star", "ops/oncall.md", "--json"]);
    assert_eq!(first["result"]["already_starred"], false);
    let second = json(&repo, &["star", "ops/oncall.md", "--json"]);
    assert_eq!(second["result"]["already_starred"], true);
    assert_eq!(
        second["result"]["starred_at"],
        first["result"]["starred_at"]
    );
    assert_eq!(starred_paths(&repo), vec!["ops/oncall.md"]);
}

#[test]
fn star_of_a_deleted_document_stays_listed_until_unstarred() {
    let (_tmp, repo) = repo_with_oncall();
    json(&repo, &["star", "ops/oncall.md", "--json"]);
    git(&repo, &["rm", "-q", "documents/ops/oncall.md"]);
    git(&repo, &["commit", "-q", "-m", "rm"]);

    let v = json(&repo, &["stars", "--json"]);
    assert_eq!(v["result"]["stars"][0]["path"], "ops/oncall.md");
    assert!(v["result"]["stars"][0]["doc"].is_null());

    let v = json(&repo, &["unstar", "ops/oncall.md", "--json"]);
    assert_eq!(v["result"]["removed"], true);
    assert!(starred_paths(&repo).is_empty());
}
