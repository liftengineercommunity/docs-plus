//! docs+ の入口。CLI・MCP サーバー・デスクトップアプリはこれを通して使う。
//!
//! - 索引は公開ブランチの HEAD が変わったら作り直す（SPEC 5.2。複数の `mcp` プロセスが動いても、
//!   各呼び出しの冒頭で HEAD を比べるだけで済む）。
//! - 読むツール（search・list・get・status）の前で lazy fetch する（SPEC 5.4。[`crate::lazy_fetch`]）。
//! - すべての応答に `as_of`（どの時点の情報か）を付ける（SPEC 5.7・MCP_DESIGN 3章）。

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use serde::Serialize;

use crate::config::{Config, Overrides};
use crate::conflict::{Conflict, ConflictStore};
use crate::docs::{self, GetParams, GetResult};
use crate::error::{Error, Result};
use crate::index::Index;
use crate::search::{self, ListParams, ListResult, SearchParams, SearchResult};
use crate::state;
use crate::{audit, config};

/// 鮮度情報。どの時点の情報かを AI と人間が必ず分かるようにする（SPEC 原則7）。
#[derive(Debug, Clone, Serialize)]
pub struct AsOf {
    /// 読み取りに使った公開ブランチのコミット（公開ブランチが無ければ None）
    pub commit: Option<String>,
    /// そのコミットの ref（ローカルの公開ブランチ。refs/heads/main など）
    #[serde(rename = "ref")]
    pub ref_name: Option<String>,
    /// 直近の fetch が終わった時刻（ISO 8601、UTC）
    pub fetched_at: Option<String>,
    /// ok / failed / not_yet（一度も fetch していない）
    pub fetch_status: &'static str,
    /// 失敗の理由（成功時は null）
    pub fetch_error: Option<String>,
}

/// UNIX ミリ秒を ISO 8601（UTC、秒まで）にする。
pub fn iso8601(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Howard Hinnant の civil_from_days
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct DocCounts {
    /// 索引にある文書の数
    pub total: usize,
    /// frontmatter などに問題がある文書の数（audit で直す）
    pub with_issues: usize,
    pub archived: usize,
    /// `.docsplusignore` で外した文書の数
    pub ignored: usize,
    /// frontmatter が読めないなどで索引に入れられなかった文書の数
    pub skipped: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub repo: String,
    /// 文書フォルダ（リポジトリのルートから）と、その決め方（config / option / auto / default）
    pub docs_dir: String,
    pub docs_dir_source: &'static str,
    pub public_branch: String,
    pub user: String,
    /// 読み込んだ設定ファイル（`.docs-plus/config.toml`・`.docs-plus/config.local.toml` のうち、あったもの）
    pub config_files: Vec<String>,
    pub docs: DocCounts,
    /// 未解決（判断待ち・保留）の食い違い。今の作業より先にメンバーに聞き直す
    pub open_conflicts: Vec<Conflict>,
    /// 自分のブランチ（docs+ が書き込んだもの）の stage 別の件数
    pub my_branches: crate::write::BranchCounts,
    /// origin の公開ブランチがローカルより何コミット先にあるか（直近の fetch の時点。どちらかが無ければ null）。
    /// 先にあれば、利用者に伝えて、了承を得てから sync で進める（OPEN_DECISIONS #13・#21）
    pub origin_ahead: Option<crate::sync::OriginAhead>,
    /// push できないことが黙って続かないよう、失敗は理由つきで出す。
    pub analytics: crate::analytics::status::AnalyticsStatus,
    /// 何度も 0 件だった語（探されているのに書かれていない知識の候補）。複数の人が探していて、人日も下限以上のものを、
    /// 人日の多い順に上限まで（下限と上限は `signals` の `ZERO_QUERY_*`。全員分と自分のローカルの記録から数える）。
    /// 無いときと、`[user] analytics = false` のときは出さない。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub knowledge_gaps: Vec<crate::analytics::signals::ZeroQuery>,
}

pub struct DocsPlus {
    pub cfg: Config,
    conn: Mutex<Connection>,
    conflicts: ConflictStore,
    index: Mutex<Arc<Index>>,
    analytics: crate::analytics::Analytics,
    background_push: crate::analytics::push::BackgroundPush,
}

impl Drop for DocsPlus {
    /// 読み取りの fetch のあとに別スレッドで始めた push を、終わるまで待つ。CLI はすぐ終わるので、
    /// 待たないと push の途中でスレッドが切られ、ロックのファイルが残る（古いとみなされる 5 分のあいだ
    /// 書き込めない）。push 自体は `PUSH_TIMEOUT` で止まる。
    fn drop(&mut self) {
        let _ = self.wait_background_push();
    }
}

impl DocsPlus {
    pub fn open(o: &Overrides) -> Result<Self> {
        let cfg = Config::load(o)?;
        let db = cfg.state_dir()?.join("state.sqlite3");
        Self::with_db(cfg, state::open(&db)?)
    }

    /// 状態 DB を指定して開く（テスト用）。
    pub fn with_db(cfg: Config, conn: Connection) -> Result<Self> {
        Ok(Self {
            conflicts: ConflictStore::new(&cfg.state_dir()?),
            cfg,
            conn: Mutex::new(conn),
            index: Mutex::new(Arc::new(Index::default())),
            analytics: crate::analytics::Analytics::default(),
            background_push: Default::default(),
        })
    }

    /// 食い違いの記録（`.git/docs-plus/conflicts/`）。
    pub fn conflicts(&self) -> &ConflictStore {
        &self.conflicts
    }

    /// 検索の行動の記録まわりの状態（保留分など）。
    pub(crate) fn analytics(&self) -> &crate::analytics::Analytics {
        &self.analytics
    }

    pub(crate) fn background_push(&self) -> &crate::analytics::push::BackgroundPush {
        &self.background_push
    }

    pub(crate) fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| Error::internal("状態 DB のロックが壊れています"))?;
        f(&conn)
    }

    /// 最新の索引。公開ブランチの HEAD が変わっていたら作り直す。
    pub fn index(&self) -> Result<Arc<Index>> {
        let head = self.cfg.read_ref().map(|(_, oid)| oid);
        let mut guard = self
            .index
            .lock()
            .map_err(|_| Error::internal("索引のロックが壊れています"))?;
        if guard.commit != head || (head.is_some() && guard.ref_name.is_none()) {
            *guard = Arc::new(Index::build(&self.cfg)?);
        }
        Ok(guard.clone())
    }

    pub fn as_of(&self, index: &Index) -> Result<AsOf> {
        let f = self.with_conn(state::fetch_state)?;
        Ok(AsOf {
            commit: index.commit.clone(),
            ref_name: index.ref_name.clone(),
            fetched_at: f.finished_at_ms.map(iso8601),
            fetch_status: f.status,
            fetch_error: f.error,
        })
    }

    /// 読むツールの前に呼ぶ。必要なら lazy fetch する（SPEC 5.4・OPEN_DECISIONS #1）。
    /// fetch の失敗は `as_of` で伝えるだけで、読む処理は止めない。状態 DB などで共通処理そのものが
    /// 失敗したときも、ログに残して前回の結果で読む。
    fn refresh_for_read(&self) {
        if let Err(e) = self.lazy_fetch() {
            tracing::warn!(
                "lazy fetch に失敗したため、前回の fetch の結果で読みます: {}",
                e.message
            );
        }
    }

    pub fn search(&self, p: &SearchParams) -> Result<(SearchResult, AsOf)> {
        self.refresh_for_read();
        let idx = self.index()?;
        let r = if self.cfg.analytics {
            // 全員分の記録（自分の未 push 分つき）で順位に倍率を掛ける（記録が無い・読めないときは
            // 読めた分だけの表で、記録の無い文書の倍率は 1.0）。
            let now_ms = crate::state::now_ms();
            let signals = self.ranking_signals(now_ms);
            search::search_with(&idx, p, &signals, now_ms / 1000)
        } else {
            search::search(&idx, p)
        };
        Ok((r, self.as_of(&idx)?))
    }

    pub fn list(&self, p: &ListParams) -> Result<(ListResult, AsOf)> {
        self.refresh_for_read();
        let idx = self.index()?;
        Ok((search::list(&idx, p), self.as_of(&idx)?))
    }

    pub fn get(&self, p: &GetParams) -> Result<(GetResult, AsOf)> {
        self.refresh_for_read();
        let idx = self.index()?;
        Ok((docs::get(&self.cfg, &idx, p)?, self.as_of(&idx)?))
    }

    /// 公開ブランチ（MCP）や `HEAD`（CLI・CI）を監査する。
    pub fn audit(&self, git_ref: Option<&str>) -> Result<(audit::AuditReport, AsOf)> {
        let idx = self.index()?;
        let report = match git_ref {
            Some(r) => audit::audit(&self.cfg, r)?,
            None => match &idx.commit {
                Some(c) => audit::audit_at(&self.cfg, c)?,
                None => {
                    return Err(Error::new(
                        crate::error::Code::NotFound,
                        format!(
                            "公開ブランチ（{}）がありません。少なくとも1コミットが必要です",
                            self.cfg.public_branch
                        ),
                    ));
                }
            },
        };
        Ok((report, self.as_of(&idx)?))
    }

    pub fn status(&self) -> Result<(Status, AsOf)> {
        self.refresh_for_read();
        let idx = self.index()?;
        let open_conflicts = self.conflicts.open_conflicts()?;
        let now_ms = crate::state::now_ms();
        // 表は 1 回だけ作り、警告（読めなかったもの）も一覧も同じ表から出す
        let signals = self.ranking_signals(now_ms);
        let analytics = self.analytics_status_after_ranking(now_ms);
        let status = Status {
            repo: self.cfg.git.root().display().to_string(),
            docs_dir: self.cfg.docs_dir.clone(),
            docs_dir_source: self.cfg.docs_dir_source,
            public_branch: self.cfg.public_branch.clone(),
            user: self.cfg.user.clone(),
            config_files: self
                .cfg
                .config_files
                .iter()
                .map(|p| p.display().to_string())
                .collect(),
            docs: DocCounts {
                total: idx.docs.len(),
                with_issues: idx.docs.iter().filter(|d| !d.issues.is_empty()).count(),
                archived: idx.docs.iter().filter(|d| d.meta.archived()).count(),
                ignored: idx.ignored,
                skipped: idx.skipped.len(),
            },
            open_conflicts,
            my_branches: self.my_branches()?,
            origin_ahead: self.origin_ahead()?,
            analytics,
            knowledge_gaps: signals.zero_queries(),
        };
        Ok((status, self.as_of(&idx)?))
    }

    /// 設定ファイルの場所（`docs+ status` の案内用）。共通・人ごとの順。
    pub fn config_file_paths(&self) -> [PathBuf; 2] {
        [config::CONFIG_FILE, config::LOCAL_CONFIG_FILE].map(|f| self.cfg.git.root().join(f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_iso8601() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso8601(1_796_990_400_000), "2026-12-11T12:00:00Z");
        assert_eq!(iso8601(951_782_400_000), "2000-02-29T00:00:00Z");
    }
}
