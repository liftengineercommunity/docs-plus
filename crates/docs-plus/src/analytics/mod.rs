//! 検索・閲覧の行動の記録（SEARCH_ANALYTICS 4 章）。
//!
//! 「その日に該当したものの集合」を利用者ごとの JSON に貯め、ローカルの orphan ブランチ
//! （`docs-plus-analytics`）に書く。main への push・順位への反映は後続のタスクで足す。
//! このファイルは #28 の後は触らない（子モジュールの中身だけを育てる）。

use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub mod day;
pub mod link;
pub mod log;
pub mod push;
pub mod recorder;
pub mod signals;
pub mod status;
pub mod store;
pub mod team;

/// ローカルの orphan ブランチ。push しない。
pub const LOCAL_REF: &str = "refs/heads/docs-plus-analytics";
/// main 側の置き場所。
pub const ANALYTICS_DIR: &str = ".docs-plus/analytics";
pub const SCHEMA: u64 = 1;
/// 保持する日数（今日を含む）。
pub const KEEP_DAYS: i64 = 90;
/// 順位に使う期間（今日を含む）。
pub const WINDOW_DAYS: i64 = 30;
/// 検索と get を結びつける時間。ちょうど 10 分は含む。
pub const LINK_WINDOW_MS: i64 = 10 * 60 * 1000;
/// AI の 1 人日あたりの重み（人間は 1）。
pub const AI_WEIGHT: f64 = 0.5;
pub const BOOST_Q: f64 = 0.3;
pub const BOOST_R: f64 = 0.1;
pub const BOOST_CAP: f64 = 2.0;
/// push の間隔（前回の試みから）。
pub const PUSH_INTERVAL_MS: i64 = 60 * 60 * 1000;
pub const PUSH_ATTEMPTS: usize = 3;
/// 記録のときにロックを待つ時間。
pub const RECORD_LOCK_WAIT: Duration = Duration::from_millis(500);
/// 終わる前に、保留になった記録を書き切るまで待つ時間。目安で、測ってはいない。短いと別の docs+ の
/// 書き込み 1 回分を待ちきれず記録が消え、長いと書けないときに終了が遅れる。
pub const RECORD_SETTLE_WAIT: Duration = Duration::from_secs(10);

/// 行動をした主体。JSON の `human` / `ai` に対応する。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Actor {
    Human,
    Ai,
}

/// 記録する行動。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Open {
        path: String,
    },
    SearchOpen {
        query: String,
        path: String,
    },
    /// 結果が 0 件だった検索。`query` は保存用の正規形（`link::query_key` の結果）。
    Zero {
        query: String,
    },
}

/// まだ書けていない記録（ロックが取れなかったとき）。
#[derive(Debug, Clone)]
pub struct Pending {
    pub day: String,
    pub actor: Actor,
    pub event: Event,
}

/// DocsPlus が持つ記録まわりの状態。
#[derive(Default)]
pub struct Analytics {
    pub pending: Mutex<Vec<Pending>>,
    pub last_search: Mutex<Option<link::LastSearch>>,
    pub ranking: Mutex<signals::Cache>,
}
