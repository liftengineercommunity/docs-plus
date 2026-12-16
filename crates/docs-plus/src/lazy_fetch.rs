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
        let Some(lock) = WriteLock::try_acquire(&self.cfg.state_dir()?)? else {
            return Ok(LazyFetch::Locked);
        };
        // ロックを待つ間に、別の docs+ が fetch を済ませたかもしれない
        if !is_due(&self.with_conn(state::fetch_state)?, now) {
            return Ok(LazyFetch::Fresh);
        }
        // 検索の記録の push も行う（SEARCH_ANALYTICS 4.6）。ただし読み取りの応答を遅らせないよう、
        // push は別スレッドで行い、ここでは待たない（D78 の手当て。ロックはそのスレッドに渡す）
        let (fetch_error, _) = self.fetch_origin_with(&lock, now, false)?;
        self.push_analytics_in_background(lock, fetch_error.is_none(), now);
        Ok(LazyFetch::Fetched)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use rusqlite::params;

    use super::*;
    use crate::config::{Config, Overrides};
    use crate::git::testutil::TestRepo;

    const MINUTE: i64 = 60_000;

    fn open(repo: &TestRepo) -> DocsPlus {
        let cfg = Config::load(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap();
        DocsPlus::with_db(cfg, state::open_in_memory().unwrap()).unwrap()
    }

    /// 最後の fetch が `ago_ms` 前に成功したことにする。返り値はその時刻。
    fn fetched_ago(dp: &DocsPlus, ago_ms: i64) -> i64 {
        let at = now_ms() - ago_ms;
        dp.with_conn(|c| {
            state::record_fetch(c, Ok(&"a".repeat(40)))?;
            c.execute(
                "UPDATE fetch_state SET finished_at_ms = ?1, last_success_at_ms = ?1",
                params![at],
            )?;
            Ok(())
        })
        .unwrap();
        at
    }

    fn finished_at(dp: &DocsPlus) -> Option<i64> {
        dp.with_conn(state::fetch_state).unwrap().finished_at_ms
    }

    fn state_at(finished_at_ms: Option<i64>) -> FetchState {
        FetchState {
            status: if finished_at_ms.is_some() {
                "ok"
            } else {
                "not_yet"
            },
            finished_at_ms,
            error: None,
            last_success_at_ms: finished_at_ms,
        }
    }

    #[test]
    fn due_after_the_interval_or_when_never_fetched() {
        let now = 100 * MINUTE;
        assert!(is_due(&state_at(None), now));
        assert!(is_due(&state_at(Some(now - 5 * MINUTE)), now));
        assert!(!is_due(&state_at(Some(now - 5 * MINUTE + 1)), now));
        assert!(!is_due(&state_at(Some(now)), now));
        // 時計が戻ったとき
        assert!(is_due(&state_at(Some(now + MINUTE)), now));
    }

    /// シナリオ: 5 分以上たっていれば fetch する
    #[test]
    fn fetches_when_the_last_fetch_is_six_minutes_old() {
        // 前提: 最後の fetch が 6 分前に終わっている
        let repo = TestRepo::new();
        let dp = open(&repo);
        let before = fetched_ago(&dp, 6 * MINUTE);
        // もし: 読むための共通処理を呼ぶ
        let r = dp.lazy_fetch().unwrap();
        // ならば: fetch が 1 回走り、fetch_state の時刻が新しくなる
        assert_eq!(r, LazyFetch::Fetched);
        let s = dp.with_conn(state::fetch_state).unwrap();
        assert_eq!(s.status, "ok");
        assert!(s.finished_at_ms.unwrap() > before);
        // 続けて呼んでも、もう fetch しない
        assert_eq!(dp.lazy_fetch().unwrap(), LazyFetch::Fresh);
    }

    /// シナリオ: 5 分たっていなければ fetch しない
    #[test]
    fn skips_when_the_last_fetch_is_one_minute_old() {
        // 前提: 最後の fetch が 1 分前に終わっている
        let repo = TestRepo::new();
        let dp = open(&repo);
        let before = fetched_ago(&dp, MINUTE);
        // もし: 共通処理を呼ぶ
        let r = dp.lazy_fetch().unwrap();
        // ならば: fetch は走らず、fetch_state の時刻は変わらない
        assert_eq!(r, LazyFetch::Fresh);
        assert_eq!(finished_at(&dp), Some(before));
    }

    /// シナリオ: ロックが取れなければスキップして前回の結果を使う
    #[test]
    fn skips_without_waiting_when_another_process_holds_the_lock() {
        // 前提: 最後の fetch から 6 分たっていて、別のプロセスがロックを持っている
        let repo = TestRepo::new();
        let dp = open(&repo);
        let before = fetched_ago(&dp, 6 * MINUTE);
        let held = WriteLock::acquire(&dp.cfg.state_dir().unwrap()).unwrap();
        // もし: 共通処理を呼ぶ
        let start = Instant::now();
        let r = dp.lazy_fetch().unwrap();
        // ならば: 待たずに戻り、前回の fetch の結果がそのまま使われる
        assert_eq!(r, LazyFetch::Locked);
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(finished_at(&dp), Some(before));
        // ロックが外れれば fetch する
        drop(held);
        assert_eq!(dp.lazy_fetch().unwrap(), LazyFetch::Fetched);
    }

    #[test]
    fn fetches_when_never_fetched() {
        let repo = TestRepo::new();
        let dp = open(&repo);
        assert_eq!(dp.lazy_fetch().unwrap(), LazyFetch::Fetched);
        assert_eq!(dp.with_conn(state::fetch_state).unwrap().status, "ok");
    }

    #[test]
    fn does_not_retry_a_failed_fetch_within_the_interval() {
        let repo = TestRepo::new();
        let dp = open(&repo);
        crate::git::testutil::git(
            &repo.clone,
            &["remote", "set-url", "origin", "/nonexistent/origin.git"],
        );
        assert_eq!(dp.lazy_fetch().unwrap(), LazyFetch::Fetched);
        let s = dp.with_conn(state::fetch_state).unwrap();
        assert_eq!(s.status, "failed");
        assert_eq!(dp.lazy_fetch().unwrap(), LazyFetch::Fresh);
        assert_eq!(finished_at(&dp), s.finished_at_ms);
    }
}
