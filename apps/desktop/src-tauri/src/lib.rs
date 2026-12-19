use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use docs_plus::analytics::link::query_key;
use docs_plus::analytics::recorder::RecordOutcome;
use docs_plus::analytics::{Actor, Event};
use docs_plus::app::{AsOf, DocsPlus, Status};
use docs_plus::audit::AuditReport;
use docs_plus::config::Overrides;
use docs_plus::docs::{GetParams, GetResult};
use docs_plus::error::Result as CoreResult;
use docs_plus::search::{Filters, ListParams, ListResult, SearchParams, SearchResult, Sort};
use docs_plus::star::{StarredDoc, StarsResult};
use docs_plus::sync::{ReviewDocument, SyncResult};
use serde::{Deserialize, Serialize};
use tauri::{Manager, State};

struct DesktopCore(Result<Arc<DocsPlus>, String>);

fn repo_arg(args: &[OsString]) -> Result<Option<PathBuf>, String> {
    match args {
        [] => Ok(None),
        [path] if path != "--repo" => Ok(Some(PathBuf::from(path))),
        [flag, path] if flag == "--repo" => Ok(Some(PathBuf::from(path))),
        _ => Err("対象を指定するには --repo にリポジトリのパスを渡してください。".into()),
    }
}

fn open_core(repo: Option<PathBuf>) -> CoreResult<DocsPlus> {
    let core = DocsPlus::open(&Overrides {
        repo,
        ..Overrides::default()
    })?;
    core.cfg.ensure_docs_dir()?;
    Ok(core)
}

impl DesktopCore {
    async fn query<T: Send + 'static>(
        &self,
        run: impl FnOnce(&DocsPlus) -> CoreResult<T> + Send + 'static,
    ) -> Result<T, String> {
        let core = self.0.clone()?;
        tauri::async_runtime::spawn_blocking(move || run(&core).map_err(|error| error.message))
            .await
            .map_err(|error| format!("読み取り処理を完了できませんでした（{error}）"))?
    }
}

fn startup_status(core: &DocsPlus) -> CoreResult<(Status, AsOf)> {
    let fetch_error = core.fetch().err();
    let (status, mut as_of) = core.status()?;
    if let Some(error) = fetch_error {
        as_of.fetch_status = "failed";
        as_of.fetch_error = Some(error.message);
    }
    Ok((status, as_of))
}

/// ウィンドウにフォーカスが戻ったときの読み直し。読む操作と同じく、間隔がたっていれば fetch する。
/// fetch の失敗は状態 DB に記録され、`status` の `AsOf` で伝わる。状態 DB が読めないなど
/// lazy fetch そのものの失敗は、続く `status` も同じ理由で失敗して画面に出るので、ここでは捨てる。
fn refreshed_status(core: &DocsPlus) -> CoreResult<(Status, AsOf)> {
    let _ = core.lazy_fetch();
    core.status()
}

/// 画面の検索結果は 30 件まで（SPEC_DIFF B・OPEN_DECISIONS）。MCP の上限とは別の、画面側の値。
const SCREEN_SEARCH_MAX: usize = 30;
/// 一度に読み込む件数。続きはスクロールで読み込む
const PAGE_SIZE: usize = 10;
/// 検索語が空のときの一覧（新しい順など）は検索ではないので 30 件で止めず、この件数ずつ読み込む
const LIST_PAGE_SIZE: usize = 30;

/// 画面の絞り込み。タグは 1 つだけ選べる
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
struct ScreenFilters {
    tag: Option<String>,
    folder: Option<String>,
    include_archived: bool,
}

impl ScreenFilters {
    fn to_core(&self, limit: usize, offset: usize) -> Filters {
        Filters {
            tags: self.tag.iter().cloned().collect(),
            folder: self.folder.clone().filter(|folder| !folder.is_empty()),
            include_archived: self.include_archived,
            limit: Some(limit),
            offset: Some(offset),
        }
    }
}

/// 画面の検索の条件。検索と、0 件だった語の記録（`record_screen_zero`）が同じ条件を使う
fn screen_search_params(query: String, filters: &ScreenFilters, offset: usize) -> SearchParams {
    let offset = offset.min(SCREEN_SEARCH_MAX);
    let limit = PAGE_SIZE.min(SCREEN_SEARCH_MAX - offset).max(1);
    SearchParams {
        query,
        filters: filters.to_core(limit, offset),
        ..SearchParams::default()
    }
}

/// 検索結果の 1 ページ。30 件に達したら、続きがあっても `next_offset` を空にして止める
fn search_docs(
    core: &DocsPlus,
    query: String,
    filters: &ScreenFilters,
    offset: usize,
) -> CoreResult<(SearchResult, AsOf)> {
    let params = screen_search_params(query, filters, offset);
    let (mut result, as_of) = core.search(&params)?;
    if result
        .next_offset
        .is_some_and(|next| next >= SCREEN_SEARCH_MAX)
    {
        result.next_offset = None;
    }
    Ok((result, as_of))
}

/// 検索語が空のときの一覧の 1 ページ
fn list_docs(
    core: &DocsPlus,
    filters: &ScreenFilters,
    sort: Sort,
    offset: usize,
) -> CoreResult<(ListResult, AsOf)> {
    core.list(&ListParams {
        filters: filters.to_core(LIST_PAGE_SIZE, offset),
        sort,
    })
}

/// 絞り込みの選択肢。core に無いので、索引の全文書（archived を含む）から集める
#[derive(Debug, Default, Serialize, PartialEq)]
struct Facets {
    /// タグの名前順
    tags: Vec<TagChoice>,
    /// 文書のあるフォルダ（途中のフォルダも含む）。名前順
    folders: Vec<String>,
}

/// タグの選択肢。件数は「archived も含める」の有無で変わるので、分けて数える
#[derive(Debug, Default, Serialize, PartialEq)]
struct TagChoice {
    name: String,
    /// archived でない文書の数（既定の絞り込みで出る数）
    count: usize,
    /// archived の文書の数
    archived: usize,
}

fn facets(core: &DocsPlus) -> CoreResult<Facets> {
    let index = core.index()?;
    let mut tags = std::collections::BTreeMap::<String, TagChoice>::new();
    let mut folders = std::collections::BTreeSet::new();
    for doc in &index.docs {
        for tag in &doc.meta.tags {
            let choice = tags.entry(tag.clone()).or_insert_with(|| TagChoice {
                name: tag.clone(),
                ..TagChoice::default()
            });
            if doc.meta.archived() {
                choice.archived += 1;
            } else {
                choice.count += 1;
            }
        }
        let mut folder = doc.path.as_str();
        while let Some((parent, _)) = folder.rsplit_once('/') {
            folders.insert(parent.to_owned());
            folder = parent;
        }
    }
    Ok(Facets {
        tags: tags.into_values().collect(),
        folders: folders.into_iter().collect(),
    })
}

/// 画面で文書を開く。開いた文書を人間の閲覧として記録する。検索結果から開いたなら `from_query` に
/// その検索語を受け取り、検索語とも結びつける（SEARCH_ANALYTICS 3 章。画面は検索語を引き継ぐので確実に結びつく）。
/// 保存できない検索語（ラベルだけ・秘密情報・長すぎ）は結びつけない。
/// 記録の失敗は文書の表示を止めない（CLI の get と同じ）。ロックが取れず保留になったら `Deferred` を返すので、
/// 呼び出し側が `flush_deferred_records` で書く（アプリを閉じるときにも書く）。
fn open_document(
    core: &DocsPlus,
    path: String,
    from_query: Option<&str>,
) -> CoreResult<(GetResult, RecordOutcome)> {
    let params = GetParams {
        paths: vec![path],
        ..GetParams::default()
    };
    let (result, _) = core.get(&params)?;
    let outcome = record_screen_open(core, &result, from_query);
    if let RecordOutcome::Failed(message) = &outcome {
        eprintln!("docs+: 検索の記録に失敗しました: {message}");
    }
    Ok((result, outcome))
}

/// 開いた文書の記録。索引の読み込みに失敗しても、記録の失敗として返すだけにする
fn record_screen_open(
    core: &DocsPlus,
    result: &GetResult,
    from_query: Option<&str>,
) -> RecordOutcome {
    let index = match core.index() {
        Ok(index) => index,
        Err(error) => return RecordOutcome::Failed(error.message),
    };
    let mut events = Vec::new();
    for doc in result
        .docs
        .iter()
        .filter(|doc| index.get(&doc.summary.path).is_some())
    {
        let path = doc.summary.path.clone();
        if let Some(query) = from_query.and_then(query_key) {
            events.push(Event::SearchOpen {
                query,
                path: path.clone(),
            });
        }
        events.push(Event::Open { path });
    }
    if events.is_empty() {
        return RecordOutcome::Unchanged;
    }
    core.record_events(Actor::Human, events, docs_plus::state::now_ms())
}

/// 画面の検索が 0 件だったとき、その検索語を人間の記録として `zero` に入れる（CLI の search と同じ。#143）。
/// 記録しない検索（当たった・タグやフォルダや `[ラベル]` で絞った・2 ページ目以降・記録を止めている）は
/// `record_zero` が判定する。保留になったら `Deferred` を返すので、呼び出し側が `flush_deferred_records` で書く。
fn record_screen_zero(
    core: &DocsPlus,
    query: String,
    filters: &ScreenFilters,
    result: &SearchResult,
) -> RecordOutcome {
    let params = screen_search_params(query, filters, result.offset);
    let outcome = core.record_zero(Actor::Human, &params, result, docs_plus::state::now_ms());
    if let RecordOutcome::Failed(message) = &outcome {
        eprintln!("docs+: 検索の記録に失敗しました: {message}");
    }
    outcome
}

/// ロックが取れず保留になった記録を、ロックを `wait` まで待って書く。
/// 文書を開いたあと・検索が 0 件だったあとと、アプリを閉じるときに呼ぶ（CLI・MCP の終わりの flush_pending と同じ）
fn flush_deferred_records(core: &DocsPlus, wait: Duration) {
    match core.flush_pending(wait, docs_plus::state::now_ms()) {
        RecordOutcome::Failed(message) => eprintln!("docs+: 検索の記録に失敗しました: {message}"),
        RecordOutcome::Deferred => {
            eprintln!("docs+: 別の docs+ がロックを持っているため、検索の記録を書けませんでした")
        }
        _ => {}
    }
}

/// 文書のスター。ペインの ☆ は付ける・外すの切り替えなので、操作のあとの一覧を返して件数と表示をそろえる
fn set_star(core: &DocsPlus, path: &str, starred: bool) -> CoreResult<Vec<StarredDoc>> {
    if starred {
        core.star(path)?;
    } else {
        core.unstar(path)?;
    }
    starred_docs(core)
}

fn starred_docs(core: &DocsPlus) -> CoreResult<Vec<StarredDoc>> {
    let (StarsResult { stars }, _) = core.stars()?;
    Ok(stars)
}

#[tauri::command]
async fn status(core: State<'_, DesktopCore>) -> Result<(Status, AsOf), String> {
    core.query(startup_status).await
}

#[tauri::command]
async fn refresh_status(core: State<'_, DesktopCore>) -> Result<(Status, AsOf), String> {
    core.query(refreshed_status).await
}

#[tauri::command]
async fn search(
    core: State<'_, DesktopCore>,
    query: String,
    filters: ScreenFilters,
    offset: usize,
) -> Result<(SearchResult, AsOf), String> {
    let (record_query, record_filters) = (query.clone(), filters.clone());
    let (result, as_of) = core
        .query(move |core| search_docs(core, query, &filters, offset))
        .await?;
    // 当たった検索は何も記録しないので、裏の処理を始めない
    if result.hits.is_empty()
        && let Ok(core) = core.0.clone()
    {
        let result = result.clone();
        // 検索結果の表示は記録を待たせない。保留になったら、ロックが空くのを待って書く
        tauri::async_runtime::spawn_blocking(move || {
            if record_screen_zero(&core, record_query, &record_filters, &result)
                == RecordOutcome::Deferred
            {
                flush_deferred_records(&core, DEFERRED_RECORD_WAIT);
            }
        });
    }
    Ok((result, as_of))
}

#[tauri::command]
async fn list_documents(
    core: State<'_, DesktopCore>,
    filters: ScreenFilters,
    sort: Sort,
    offset: usize,
) -> Result<(ListResult, AsOf), String> {
    core.query(move |core| list_docs(core, &filters, sort, offset))
        .await
}

#[tauri::command]
async fn search_facets(core: State<'_, DesktopCore>) -> Result<Facets, String> {
    core.query(facets).await
}

#[tauri::command]
async fn get_document(
    core: State<'_, DesktopCore>,
    path: String,
    from_query: Option<String>,
) -> Result<GetResult, String> {
    let (result, outcome) = core
        .query(move |core| open_document(core, path, from_query.as_deref()))
        .await?;
    if outcome == RecordOutcome::Deferred
        && let Ok(core) = core.0.clone()
    {
        // 文書の表示は待たせず、裏でロックが空くのを待って書く
        tauri::async_runtime::spawn_blocking(move || {
            flush_deferred_records(&core, DEFERRED_RECORD_WAIT)
        });
    }
    Ok(result)
}

#[tauri::command]
async fn review_documents(core: State<'_, DesktopCore>) -> Result<Vec<ReviewDocument>, String> {
    core.query(DocsPlus::documents_to_review).await
}

/// 取り込みの画面（SPEC_DIFF A-7）。取り込みの操作はせず、取り込み待ちの文書と事前チェックの結果だけを返す
#[derive(Debug, Serialize)]
struct SyncPreview {
    /// 事前チェック（sync の dry_run）を通ったときの結果
    check: Option<SyncResult>,
    /// 取り込めないときの理由と復旧手順（core のメッセージのまま）
    blocked: Option<String>,
    /// origin の公開ブランチ側で変わった文書。手元に無い文書は title が null
    incoming: Vec<IncomingDoc>,
}

#[derive(Debug, Serialize)]
struct IncomingDoc {
    path: String,
    /// 手元の版のタイトル。手元に無い文書は None
    title: Option<String>,
    /// origin で消された文書（取り込むと手元からも消える）
    deleted: bool,
}

/// dry_run は fetch するので、呼ぶのは画面で取り込みの一覧を開いたときだけにする
fn sync_preview(core: &DocsPlus) -> CoreResult<SyncPreview> {
    let (check, blocked) = match core.sync(true) {
        Ok(result) => (Some(result), None),
        Err(error) => (None, Some(error.message)),
    };
    let index = core.index()?;
    let git = &core.cfg.git;
    let origin = git.resolve_commit(&core.cfg.origin_public_ref());
    let incoming = core
        .changed_doc_paths()?
        .into_iter()
        .map(|path| IncomingDoc {
            title: index.get(&path).map(|doc| doc.summary().title),
            deleted: origin
                .as_deref()
                .is_some_and(|commit| git.blob_oid(commit, &core.cfg.repo_path(&path)).is_none()),
            path,
        })
        .collect();
    Ok(SyncPreview {
        check,
        blocked,
        incoming,
    })
}

#[tauri::command]
async fn preview_sync(core: State<'_, DesktopCore>) -> Result<SyncPreview, String> {
    core.query(sync_preview).await
}

/// 監査の画面。MCP の audit と同じく、ローカルの公開ブランチの文書を調べる
fn audit_docs(core: &DocsPlus) -> CoreResult<AuditReport> {
    let (report, _) = core.audit(None)?;
    Ok(report)
}

#[tauri::command]
async fn audit_documents(core: State<'_, DesktopCore>) -> Result<AuditReport, String> {
    core.query(audit_docs).await
}

#[tauri::command]
async fn stars(core: State<'_, DesktopCore>) -> Result<Vec<StarredDoc>, String> {
    core.query(starred_docs).await
}

#[tauri::command]
async fn set_document_star(
    core: State<'_, DesktopCore>,
    path: String,
    starred: bool,
) -> Result<Vec<StarredDoc>, String> {
    core.query(move |core| set_star(core, &path, starred)).await
}

/// 保留になった記録を、裏でロックが空くのを待つ時間
const DEFERRED_RECORD_WAIT: Duration = Duration::from_secs(30);
/// アプリを閉じるときに、保留の記録のためにロックを待つ時間（MCP の終了時と同じ）
const EXIT_RECORD_WAIT: Duration = Duration::from_secs(10);

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let args: Vec<_> = std::env::args_os().skip(1).collect();
            let core = repo_arg(&args)
                .and_then(|repo| open_core(repo).map(Arc::new).map_err(|error| error.message));
            app.manage(DesktopCore(core));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            status,
            refresh_status,
            search,
            list_documents,
            search_facets,
            get_document,
            review_documents,
            stars,
            set_document_star,
            audit_documents,
            preview_sync
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app, event| {
            // 終わるとき、(1) 起動時の fetch のあとに別スレッドで始めた検索の記録の push を待ち
            //     （DocsPlus は落とされないので、途中で切られると書き込みのロックのファイルが残るため）、
            // (2) ロックが取れず保留になっていた記録を書く（best effort）。
            // push を先に待つのは、push がロックを持っている間に (2) を始めると、ロックの待ち時間を使い切って書けないため
            if let tauri::RunEvent::Exit = event
                && let Ok(core) = &app.state::<DesktopCore>().0
            {
                core.wait_background_push();
                flush_deferred_records(core, EXIT_RECORD_WAIT);
            }
        });
}

#[cfg(test)]
mod tests;
