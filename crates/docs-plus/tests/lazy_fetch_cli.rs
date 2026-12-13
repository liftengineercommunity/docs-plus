//! CLI（`docs+ search` など）も、読む前に lazy fetch する（SPEC 5.4・issue #21）。

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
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
}

/// シナリオ: fetch に失敗しても読める
#[test]
fn search_still_answers_when_origin_is_unreachable() {
    // 前提: origin に接続できない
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
    let missing = tmp.path().join("missing.git");
    git(
        &work,
        &["remote", "add", "origin", missing.to_str().unwrap()],
    );

    // もし: docs+ search を実行する
    let out = Command::new(env!("CARGO_BIN_EXE_docs-plus"))
        .args(["--repo", work.to_str().unwrap(), "search", "当番", "--json"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();

    // ならば: 検索結果は出て、as_of.fetch_status が failed になる
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["result"]["hits"][0]["path"], "ops/oncall.md");
    assert_eq!(v["as_of"]["fetch_status"], "failed");
    assert!(
        v["as_of"]["fetch_error"]
            .as_str()
            .is_some_and(|e| !e.is_empty())
    );
    assert!(v["as_of"]["fetched_at"].is_string());
}
