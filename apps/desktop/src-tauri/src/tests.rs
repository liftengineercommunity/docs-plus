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

    let all = ScreenFilters::default();
    let (search, _) = search_docs(&core, "[api] 決済".into(), &all, 0).unwrap();
    assert_eq!(search.hits.len(), 10);
    assert_eq!(search.next_offset, Some(10));
    assert_eq!(search.hits[0].doc.path, "a.md");
    // 続きは 30 件で止める。32 件当たっても、3 ページ目で続きを読まなくなる。
    let (second, _) = search_docs(&core, "[api] 決済".into(), &all, 10).unwrap();
    assert_eq!(second.next_offset, Some(20));
    let (third, _) = search_docs(&core, "[api] 決済".into(), &all, 20).unwrap();
    assert_eq!(third.hits.len(), 10);
    assert!(third.has_more);
    assert_eq!(third.next_offset, None);
    assert!(
        search.hits[0]
            .excerpt
            .iter()
            .any(|part| part.hit && part.text == "決済")
    );
    assert!(
        search_docs(&core, "存在しない語".into(), &all, 0)
            .unwrap()
            .0
            .hits
            .is_empty()
    );

    let result = open_document(&core, "a.md".into(), None).unwrap().0;
    let doc = &result.docs[0];
    assert!(doc.body.contains("## 決済を開始する"));
    assert_eq!(doc.related[0].title.as_deref(), Some("関連"));
    assert!(doc.related[1].title.is_none());
    assert_eq!(doc.backlinks.len(), 31);
    let linked = open_document(&core, doc.backlinks[0].path.clone(), None)
        .unwrap()
        .0;
    assert_eq!(linked.docs[0].summary.title, "参考");
    assert_eq!(
        open_document(&core, "missing.md".into(), None)
            .unwrap()
            .0
            .missing,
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

fn commit_at(repo: &Path, date: &str) {
    git(repo, &["add", "-A"]);
    let result = Command::new("git")
        .current_dir(repo)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .args([
            "-c",
            "user.name=Test User",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "fixture",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

/// タグ ops の文書が 2 件（片方は ops/ の下）、ops の無い文書が 1 件、archived が 1 件。
/// 更新は old.md → ops/deploy.md → note.md → archived.md の順。
fn filter_fixture() -> (tempfile::TempDir, DocsPlus) {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "-qb", "main"]);
    let folder = root.join("documents");
    fs::create_dir_all(folder.join("ops/runbook")).unwrap();
    fs::write(
        folder.join("old.md"),
        "---\ntitle: 古いデプロイ\ntags: [ops]\n---\nデプロイ\n",
    )
    .unwrap();
    commit_at(root, "2026-01-01T00:00:00Z");
    fs::write(
        folder.join("ops/runbook/deploy.md"),
        "---\ntitle: デプロイ手順\ntags: [ops, api]\n---\nデプロイ\n",
    )
    .unwrap();
    commit_at(root, "2026-02-01T00:00:00Z");
    fs::write(
        folder.join("note.md"),
        "---\ntitle: メモ\ntags: [memo]\n---\nデプロイの話\n",
    )
    .unwrap();
    commit_at(root, "2026-03-01T00:00:00Z");
    fs::write(
        folder.join("archived.md"),
        "---\ntitle: 昔の手順\ntags: [ops]\nstatus: archived\n---\nデプロイ\n",
    )
    .unwrap();
    commit_at(root, "2026-04-01T00:00:00Z");
    let core = open_core(Some(root.into())).unwrap();
    (repo, core)
}

fn paths(docs: &[docs_plus::index::DocSummary]) -> Vec<&str> {
    docs.iter().map(|doc| doc.path.as_str()).collect()
}

#[test]
fn lists_newest_first_when_the_query_is_empty() {
    let (_repo, core) = filter_fixture();
    let (list, _) = list_docs(&core, &ScreenFilters::default(), Sort::Newest, 0).unwrap();
    assert_eq!(
        paths(&list.docs),
        ["note.md", "ops/runbook/deploy.md", "old.md"]
    );
    assert!(!list.has_more);

    let with_archived = ScreenFilters {
        include_archived: true,
        ..ScreenFilters::default()
    };
    let (list, _) = list_docs(&core, &with_archived, Sort::Newest, 0).unwrap();
    assert_eq!(list.docs[0].path, "archived.md");
}

#[test]
fn narrows_search_and_list_by_tag_and_folder() {
    let (_repo, core) = filter_fixture();
    let ops = ScreenFilters {
        tag: Some("ops".into()),
        ..ScreenFilters::default()
    };
    let (search, _) = search_docs(&core, "デプロイ".into(), &ops, 0).unwrap();
    let mut hits: Vec<_> = search
        .hits
        .iter()
        .map(|hit| hit.doc.path.as_str())
        .collect();
    hits.sort();
    assert_eq!(hits, ["old.md", "ops/runbook/deploy.md"]);
    let (list, _) = list_docs(&core, &ops, Sort::Path, 0).unwrap();
    assert_eq!(paths(&list.docs), ["old.md", "ops/runbook/deploy.md"]);

    let folder = ScreenFilters {
        folder: Some("ops".into()),
        ..ScreenFilters::default()
    };
    let (list, _) = list_docs(&core, &folder, Sort::Path, 0).unwrap();
    assert_eq!(paths(&list.docs), ["ops/runbook/deploy.md"]);
}

fn tag(name: &str, count: usize, archived: usize) -> TagChoice {
    TagChoice {
        name: name.into(),
        count,
        archived,
    }
}

#[test]
fn collects_tag_and_folder_choices_from_all_documents() {
    let (_repo, core) = filter_fixture();
    assert_eq!(
        facets(&core).unwrap(),
        Facets {
            tags: vec![tag("api", 1, 0), tag("memo", 1, 0), tag("ops", 2, 1)],
            folders: vec!["ops".into(), "ops/runbook".into()],
        }
    );
}

#[test]
fn stars_and_unstars_a_document_from_the_pane() {
    let (_repo, core) = filter_fixture();
    assert!(starred_docs(&core).unwrap().is_empty());

    let stars = set_star(&core, "note.md", true).unwrap();
    assert_eq!(stars.len(), 1);
    assert_eq!(stars[0].path, "note.md");
    assert_eq!(stars[0].doc.as_ref().unwrap().title, "メモ");
    // 二度押しても 1 件のまま
    assert_eq!(set_star(&core, "note.md", true).unwrap().len(), 1);

    assert!(set_star(&core, "note.md", false).unwrap().is_empty());
    assert!(set_star(&core, "missing.md", true).is_err());
}

#[test]
fn audits_the_local_public_branch() {
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "-qb", "main"]);
    fs::create_dir(root.join("documents")).unwrap();
    fs::write(
        root.join("documents/a.md"),
        "---\ntitle: A\nsummary: a\ntags: [ops]\nrelated: [missing.md]\n---\n本文\n",
    )
    .unwrap();
    commit(root);
    let core = open_core(Some(root.into())).unwrap();

    let report = audit_docs(&core).unwrap();
    assert_eq!(report.doc_count, 1);
    assert!(
        report
            .findings
            .iter()
            .any(|finding| finding.path == "a.md" && finding.kind == "related"),
        "{:?}",
        report.findings
    );
}

/// origin（src）と、それを clone した手元（work）。手元の main はチェックアウトしている。
fn cloned_fixture() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let work = dir.path().join("work");
    fs::create_dir_all(src.join("documents")).unwrap();
    git(&src, &["init", "-qb", "main"]);
    fs::write(src.join("documents/a.md"), "---\ntitle: A\n---\n").unwrap();
    commit(&src);
    git(
        dir.path(),
        &["clone", "-q", src.to_str().unwrap(), work.to_str().unwrap()],
    );
    (dir, src, work)
}

#[test]
fn previews_sync_without_moving_the_local_branch() {
    let (_dir, src, work) = cloned_fixture();
    fs::write(src.join("documents/b.md"), "---\ntitle: B\n---\n").unwrap();
    commit(&src);
    let core = open_core(Some(work.clone())).unwrap();
    let before = core.cfg.read_ref().unwrap().1;

    let preview = sync_preview(&core).unwrap();

    assert_eq!(preview.check.as_ref().unwrap().status, "dry_run");
    assert!(preview.blocked.is_none());
    assert_eq!(preview.incoming.len(), 1);
    assert_eq!(preview.incoming[0].path, "b.md");
    // 手元にまだ無い文書なので title は無い
    assert!(preview.incoming[0].title.is_none());
    assert!(!preview.incoming[0].deleted);
    assert_eq!(core.cfg.read_ref().unwrap().1, before);
}

#[test]
fn previews_documents_deleted_on_origin() {
    let (_dir, src, work) = cloned_fixture();
    // a.md を消すとフォルダが空になって消えるので、b.md を先に置く
    fs::write(src.join("documents/b.md"), "---\ntitle: B\n---\n").unwrap();
    git(&src, &["rm", "-q", "documents/a.md"]);
    commit(&src);
    let core = open_core(Some(work)).unwrap();

    let preview = sync_preview(&core).unwrap();

    let a = preview
        .incoming
        .iter()
        .find(|doc| doc.path == "a.md")
        .unwrap();
    // 手元にはあるので title は付くが、取り込むと消える
    assert_eq!(a.title.as_deref(), Some("A"));
    assert!(a.deleted);
    let b = preview
        .incoming
        .iter()
        .find(|doc| doc.path == "b.md")
        .unwrap();
    assert!(!b.deleted);
}

#[test]
fn previews_why_sync_is_blocked() {
    let (_dir, src, work) = cloned_fixture();
    fs::write(src.join("documents/b.md"), "---\ntitle: B\n---\n").unwrap();
    commit(&src);
    fs::write(work.join("documents/c.md"), "---\ntitle: C\n---\n").unwrap();
    commit(&work);
    let core = open_core(Some(work)).unwrap();

    let preview = sync_preview(&core).unwrap();

    assert!(preview.check.is_none());
    assert!(preview.blocked.unwrap().contains("ff-only"));
}

#[test]
fn records_documents_opened_from_screen_search_results() {
    let (_repo, core) = filter_fixture();
    let all = ScreenFilters::default();
    let (before, _) = search_docs(&core, "デプロイ".into(), &all, 0).unwrap();
    let note = before
        .hits
        .iter()
        .find(|hit| hit.doc.path == "note.md")
        .unwrap();
    assert_eq!(note.signals.unwrap().reads_30d, 0.0);

    open_document(&core, "note.md".into(), Some("デプロイ")).unwrap();

    // 検索結果から開いたので、同じ検索語の Q と、直近 30 日の R の両方に加わる。
    let (after, _) = search_docs(&core, "デプロイ".into(), &all, 0).unwrap();
    let note = after
        .hits
        .iter()
        .find(|hit| hit.doc.path == "note.md")
        .unwrap();
    let signals = note.signals.unwrap();
    assert_eq!(signals.query_opens, 1.0);
    assert_eq!(signals.reads_30d, 1.0);

    // 検索結果からではなく開いた文書（関連文書のリンクなど）は、閲覧（R）だけに数える。
    open_document(&core, "old.md".into(), None).unwrap();
    let (again, _) = search_docs(&core, "デプロイ".into(), &all, 0).unwrap();
    let old = again
        .hits
        .iter()
        .find(|hit| hit.doc.path == "old.md")
        .unwrap();
    let signals = old.signals.unwrap();
    assert_eq!(signals.query_opens, 0.0);
    assert_eq!(signals.reads_30d, 1.0);
}

#[test]
fn writes_records_deferred_by_the_lock_when_flushed() {
    let (_repo, core) = filter_fixture();
    // 別の docs+ が書き込みのロックを持っている間に、検索結果から文書を開く
    let lock = core.cfg.state_dir().unwrap().join("write.lock");
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    std::fs::write(&lock, "").unwrap();
    let (result, outcome) = open_document(&core, "note.md".into(), Some("デプロイ")).unwrap();
    assert_eq!(result.docs.len(), 1, "記録が保留でも文書は開ける");
    assert_eq!(outcome, RecordOutcome::Deferred);

    // ロックが空いたあとに書き出せば、保留の記録が残る（アプリを閉じるときも同じ関数で書く）
    std::fs::remove_file(&lock).unwrap();
    flush_deferred_records(&core, Duration::from_secs(1));
    let all = ScreenFilters::default();
    let (after, _) = search_docs(&core, "デプロイ".into(), &all, 0).unwrap();
    let note = after
        .hits
        .iter()
        .find(|hit| hit.doc.path == "note.md")
        .unwrap();
    assert_eq!(note.signals.unwrap().query_opens, 1.0);
}

/// ローカルの記録の、人間の 0 件だった語（全部の日をまとめる）
fn human_zero_queries(core: &DocsPlus) -> Vec<String> {
    let local = docs_plus::analytics::store::read_local(&core.cfg.git, &core.cfg.user).unwrap();
    local
        .log
        .days
        .values()
        .flat_map(|day| day.human.zero.iter().cloned())
        .collect()
}

#[test]
fn records_zero_result_screen_search_as_human() {
    let (_repo, core) = filter_fixture();
    let all = ScreenFilters::default();
    let (result, _) = search_docs(&core, "展開 カナリア".into(), &all, 0).unwrap();
    assert!(result.hits.is_empty());
    let outcome = record_screen_zero(&core, "展開 カナリア".into(), &all, &result);
    assert!(matches!(outcome, RecordOutcome::Written(_)), "{outcome:?}");
    // CLI の search と同じく、語を並べ替えた形で人間の記録に入る
    assert_eq!(human_zero_queries(&core), ["カナリア 展開"]);
}

#[test]
fn does_not_record_screen_searches_that_hit_or_are_narrowed() {
    let (_repo, core) = filter_fixture();
    let all = ScreenFilters::default();
    let ops = ScreenFilters {
        tag: Some("ops".into()),
        ..ScreenFilters::default()
    };
    let folder = ScreenFilters {
        folder: Some("ops".into()),
        ..ScreenFilters::default()
    };
    for (query, filters, offset) in [
        // 当たる検索
        ("デプロイ", &all, 0),
        // タグ・フォルダ・`[ラベル]` で絞った検索
        ("カナリア", &ops, 0),
        ("カナリア", &folder, 0),
        ("[api] カナリア", &all, 0),
        // 2 ページ目以降の検索（続きが空なだけ）
        ("デプロイ", &all, 20),
    ] {
        let (result, _) = search_docs(&core, query.into(), filters, offset).unwrap();
        assert_eq!(
            record_screen_zero(&core, query.into(), filters, &result),
            RecordOutcome::Unchanged,
            "{query} {filters:?} {offset}"
        );
    }
    assert!(human_zero_queries(&core).is_empty());
}

#[test]
fn writes_zero_result_records_deferred_by_the_lock_when_flushed() {
    let (_repo, core) = filter_fixture();
    let all = ScreenFilters::default();
    // 別の docs+ が書き込みのロックを持っている間に、0 件の検索をする
    let lock = core.cfg.state_dir().unwrap().join("write.lock");
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    std::fs::write(&lock, "").unwrap();
    let (result, _) = search_docs(&core, "カナリア".into(), &all, 0).unwrap();
    assert_eq!(
        record_screen_zero(&core, "カナリア".into(), &all, &result),
        RecordOutcome::Deferred
    );
    assert!(human_zero_queries(&core).is_empty());

    // ロックが空いたあとに書き出せば、保留の記録が残る（アプリを閉じるときも同じ関数で書く）
    std::fs::remove_file(&lock).unwrap();
    flush_deferred_records(&core, Duration::from_secs(1));
    assert_eq!(human_zero_queries(&core), ["カナリア"]);
}
