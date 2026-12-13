//! lazy fetch（SPEC 5.4・OPEN_DECISIONS #1）。読むツールの前で、最後の fetch から
//! [`LAZY_FETCH_INTERVAL`] たっていれば fetch する。
//!
//! - 読み取り系なので、ロック（`write.lock`）を取れなければ待たずにスキップし、前回の結果を使う。
//!   ロックを持っているのは書き込み系・sync か、別の読み取り系の lazy fetch で、どちらも自分で fetch する。
//! - 書き込み系は今までどおり、ロックを待って必ず fetch する（`write.rs` の `prepare`）。ここは通らない。
//! - 失敗した fetch も「最後の fetch」に数え、5 分は再試行しない。オフラインのときに、読むたびに
//!   接続のタイムアウトを待たせないため。失敗は `as_of.fetch_status` で伝わり、書く前の fetch は
//!   この間隔に関係なく走る。

use std::time::Duration;

use serde::Serialize;

use crate::app::DocsPlus;
use crate::error::Result;
use crate::state::{self, FetchState, now_ms};
use crate::write::WriteLock;

/// 読み取り系が fetch し直すまでの間隔（SPEC_DIFF B の「lazy fetch の間隔」）。
pub const LAZY_FETCH_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// lazy fetch で何をしたか。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LazyFetch {
    /// fetch した（成否は `fetch_state` に記録した）
    Fetched,
    /// 前回の fetch から間隔がたっていないので、しなかった
    Fresh,
    /// 別の docs+ がロックを持っていたので、しなかった
    Locked,
}

/// 前回の fetch から `LAZY_FETCH_INTERVAL` たったか。一度も fetch していなければ、たったものとする。
/// 時計が戻って前回が未来になったときも、たったものとする（戻った分だけ fetch が止まらないように）。
pub fn is_due(state: &FetchState, now_ms: i64) -> bool {
    match state.finished_at_ms {
        None => true,
        Some(at) => {
            let elapsed = now_ms - at;
            elapsed < 0 || elapsed >= LAZY_FETCH_INTERVAL.as_millis() as i64
        }
    }
}

impl DocsPlus {
    /// 読み取り系の前に呼ぶ。間隔がたっていれば、ロックを取れたときだけ fetch して記録する。
    pub fn lazy_fetch(&self) -> Result<LazyFetch> {
        let now = now_ms();
        if !is_due(&self.with_conn(state::fetch_state)?, now) {
            return Ok(LazyFetch::Fresh);
        }
        let Some(_lock) = WriteLock::try_acquire(&self.cfg.state_dir()?)? else {
            return Ok(LazyFetch::Locked);
        };
        // ロックを待つ間に、別の docs+ が fetch を済ませたかもしれない
        if !is_due(&self.with_conn(state::fetch_state)?, now) {
            return Ok(LazyFetch::Fresh);
        }
        self.fetch_origin()?;
        Ok(LazyFetch::Fetched)
    }
}
