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
fn searches_up_to_thirty_and_reads_related_documents() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "-qb", "main"]);
    let folder = root.join("documents");
    fs::create_dir(&folder).unwrap();
    fs::write(
        folder.join("a.md"),
        "---\ntitle: 決済手順\ntags: [api]\nsummary: 手順\nrelated: [c.md, missing.md]\n---\n## 決済を開始する\n",
    )
    .unwrap();
    for n in 0..31 {
        fs::write(
            folder.join(format!("doc-{n:02}.md")),
            "---\ntitle: 参考\ntags: [api]\nsummary: 参考資料\nrelated: [a.md]\n---\n決済の例\n",
        )
        .unwrap();
    }
    fs::write(folder.join("c.md"), "---\ntitle: 関連\n---\n").unwrap();
    commit(root);
    let core = open_core(Some(root.into())).unwrap();

    let (search, _) = search_docs(&core, "[api] 決済".into()).unwrap();
    assert_eq!(search.hits.len(), 30);
    assert!(search.has_more);
    assert_eq!(search.hits[0].doc.path, "a.md");
    assert!(
        search.hits[0]
            .excerpt
            .iter()
            .any(|part| part.hit && part.text == "決済")
    );
    assert!(
        search_docs(&core, "存在しない語".into())
            .unwrap()
            .0
            .hits
            .is_empty()
    );

    let result = read_document(&core, "a.md".into()).unwrap();
    let doc = &result.docs[0];
    assert!(doc.body.contains("## 決済を開始する"));
    assert_eq!(doc.related[0].title.as_deref(), Some("関連"));
    assert!(doc.related[1].title.is_none());
    assert_eq!(doc.backlinks.len(), 31);
    let linked = read_document(&core, doc.backlinks[0].path.clone()).unwrap();
    assert_eq!(linked.docs[0].summary.title, "参考");
    assert_eq!(
        read_document(&core, "missing.md".into()).unwrap().missing,
        ["missing.md"]
    );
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

#[test]
fn refreshed_status_keeps_reporting_the_recorded_fetch_failure() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "-qb", "main"]);
    fs::create_dir(root.join("documents")).unwrap();
    fs::write(root.join("documents/a.md"), "---\ntitle: A\n---\n").unwrap();
    commit(root);
    let core = open_core(Some(root.into())).unwrap();
    startup_status(&core).unwrap();

    fs::write(root.join("documents/b.md"), "---\ntitle: B\n---\n").unwrap();
    commit(root);
    let (status, as_of) = refreshed_status(&core).unwrap();

    // アプリの外で増えた文書を読み直し、origin に届かなかったことも伝え続ける。
    assert_eq!(status.docs.total, 2);
    assert_eq!(as_of.fetch_status, "failed");
    assert!(as_of.fetch_error.is_some());
}
