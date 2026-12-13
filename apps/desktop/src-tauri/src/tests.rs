use std::fs;
use std::path::Path;
use std::process::Command;

use super::*;

fn git(repo: &Path, args: &[&str]) {
    let result = Command::new("git")
        .current_dir(repo)
        .arg("-c")
        .arg("user.name=Test User")
        .arg("-c")
        .arg("user.email=test@example.com")
        .arg("-c")
        .arg("commit.gpgsign=false")
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn commit(repo: &Path) {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-qm", "fixture"]);
}

#[test]
fn opens_repo_and_reports_missing_docs_folder() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "-qb", "main"]);
    fs::write(root.join("README.md"), "# Example").unwrap();
    commit(root);
    match open_core(Some(root.into())) {
        Err(error) => assert!(
            error
                .message
                .contains("文書フォルダ「documents」が見つかりません")
        ),
        Ok(_) => panic!("opened a repository without the documents directory"),
    }
    fs::create_dir(root.join("documents")).unwrap();
    fs::write(root.join("documents/a.md"), "---\ntitle: A\n---\n").unwrap();
    commit(root);
    let core = open_core(Some(root.into())).unwrap();
    let (status, as_of) = startup_status(&core).unwrap();
    assert_eq!(status.repo, core.cfg.git.root().display().to_string());
    assert_eq!(status.docs.total, 1);
    // origin が無い場合も、文書数と失敗理由の両方を返す。
    assert_eq!(as_of.fetch_status, "failed");
    assert!(as_of.fetch_error.is_some());
}

#[test]
fn startup_status_keeps_local_documents_when_fetch_lock_times_out() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "-qb", "main"]);
    fs::create_dir(root.join("documents")).unwrap();
    fs::write(root.join("documents/a.md"), "---\ntitle: A\n---\n").unwrap();
    commit(root);
    let core = open_core(Some(root.into())).unwrap();

    let state_dir = core.cfg.state_dir().unwrap();
    fs::create_dir_all(&state_dir).unwrap();
    fs::write(state_dir.join("write.lock"), "").unwrap();

    let (status, as_of) = startup_status(&core).unwrap();

    assert_eq!(status.docs.total, 1);
    assert_eq!(as_of.fetch_status, "failed");
    assert!(
        as_of
            .fetch_error
            .unwrap()
            .contains("別の docs+ が書き込み中")
    );
}
