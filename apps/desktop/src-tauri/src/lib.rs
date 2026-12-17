use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use docs_plus::app::{AsOf, DocsPlus, Status};
use docs_plus::config::Overrides;
use docs_plus::docs::{GetParams, GetResult};
use docs_plus::error::Result as CoreResult;
use docs_plus::search::{Filters, SearchParams, SearchResult};
use docs_plus::sync::ReviewDocument;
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

fn search_docs(core: &DocsPlus, query: String) -> CoreResult<(SearchResult, AsOf)> {
    core.search(&SearchParams {
        query,
        filters: Filters {
            limit: Some(30),
            ..Filters::default()
        },
        ..SearchParams::default()
    })
}

fn read_document(core: &DocsPlus, path: String) -> CoreResult<GetResult> {
    let (result, _) = core.get(&GetParams {
        paths: vec![path],
        ..GetParams::default()
    })?;
    Ok(result)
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
) -> Result<(SearchResult, AsOf), String> {
    core.query(move |core| search_docs(core, query)).await
}

#[tauri::command]
async fn get_document(core: State<'_, DesktopCore>, path: String) -> Result<GetResult, String> {
    core.query(move |core| read_document(core, path)).await
}

#[tauri::command]
async fn review_documents(core: State<'_, DesktopCore>) -> Result<Vec<ReviewDocument>, String> {
    core.query(DocsPlus::documents_to_review).await
}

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
            get_document,
            review_documents
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests;
