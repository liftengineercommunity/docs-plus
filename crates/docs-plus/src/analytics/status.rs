//! status の analytics の節（#33）。
//!
//! push の結果（PushState、#31）と、まだ main に無い記録の件数を、`status` に載せる形にする。
//! push できないことが黙って続くのが一番危険なので、失敗は理由つきで見えるようにする（SPEC 原則 7）。
//! status は Err にしない。数えられないものは null にする。

use serde::Serialize;

use crate::app::{DocsPlus, iso8601};

use super::ANALYTICS_DIR;
use super::log::UserLog;
use super::push::{PushState, load_push_state};
use super::store::{read_local, user_file};

/// `status` の `analytics`。
#[derive(Debug, Clone, Serialize)]
pub struct AnalyticsStatus {
    /// 記録を取っているか（`[user] analytics = false` なら false）。
    pub enabled: bool,
    /// 最後に push できた時刻。一度も無ければ null。失敗が続いていても、最後に成功した時刻のまま。
    pub last_push_at: Option<String>,
    /// `ok`（最後の試みが成功）・`failed`（最後の試みが失敗）・`not_yet`（まだ push していない）。
    pub last_push_status: &'static str,
    /// `failed` のときの理由。
    pub last_push_error: Option<String>,
    /// 最後に push を試みた時刻（成否を問わない）。
    pub last_attempt_at: Option<String>,
    /// origin の公開ブランチの自分のファイルに、ローカルの記録を比べて足りない件数。
    /// 数えられないとき（origin に公開ブランチが無い・読めない・opt-out）は null。
    pub unpushed: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// PushState から、時刻・状態・理由の部分を作る。`unpushed` と `warnings` は呼び出し側で決める。
fn from_push_state(enabled: bool, s: &PushState) -> AnalyticsStatus {
    let last_push_status = match s.last_outcome.as_deref() {
        Some("ok") => "ok",
        Some("failed") => "failed",
        _ => "not_yet",
    };
    AnalyticsStatus {
        enabled,
        last_push_at: s.last_success_at_ms.map(iso8601),
        last_push_status,
        last_push_error: if last_push_status == "failed" {
            s.last_error.clone()
        } else {
            None
        },
        last_attempt_at: s.last_attempt_at_ms.map(iso8601),
        unpushed: None,
        warnings: Vec::new(),
    }
}

impl DocsPlus {
    /// push の状況。Err にしない（読めないものは既定値・null に落とす）。
    pub fn analytics_status(&self) -> AnalyticsStatus {
        let state = match self.cfg.state_dir() {
            Ok(dir) => load_push_state(&dir),
            Err(_) => PushState::default(),
        };
        let mut st = from_push_state(self.cfg.analytics, &state);
        if self.cfg.analytics {
            st.unpushed = self.count_unpushed();
        }
        st
    }

    /// origin の公開ブランチの自分のファイルに無い、ローカルの記録の件数（git は 4 回前後）。
    /// origin に公開ブランチが無い・ファイルが壊れている・ローカルが読めないときは None。
    /// まだ書かれていない保留分は数えない（ロックを取らず、書き込みもしない）。
    fn count_unpushed(&self) -> Option<usize> {
        let git = &self.cfg.git;
        let local = read_local(git, &self.cfg.user).ok()?.log;
        let base = git.resolve_commit(&self.cfg.origin_public_ref())?;
        let file = format!("{ANALYTICS_DIR}/{}", user_file(&self.cfg.user));
        let remote = match git.read_file(&base, &file) {
            None => UserLog::new(&crate::write::user_slug(&self.cfg.user)),
            Some(bytes) => UserLog::parse(&bytes).ok()?,
        };
        Some(local.count_missing_from(&remote))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::push::PushOutcome;
    use crate::analytics::{Actor, Event};
    use crate::config::Overrides;
    use crate::git::testutil::TestRepo;
    use crate::write::WriteLock;

    const NOW: i64 = 1_796_990_400_000; // 2026-12-11T12:00:00Z

    fn repo() -> TestRepo {
        let repo = TestRepo::new();
        repo.commit_files(
            &[
                (
                    "documents/ops/release.md",
                    "---\ntitle: リリース\n---\n本文\n",
                ),
                ("documents/ops/oncall.md", "---\ntitle: 当番\n---\n本文\n"),
            ],
            "docs",
        );
        repo
    }

    fn open(repo: &TestRepo) -> DocsPlus {
        DocsPlus::open(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap()
    }

    fn record(dp: &DocsPlus, paths: &[&str]) {
        let events = paths
            .iter()
            .map(|p| Event::Open { path: (*p).into() })
            .collect();
        let out = dp.record_events(Actor::Human, events, NOW);
        assert!(
            matches!(out, super::super::recorder::RecordOutcome::Written(_)),
            "{out:?}"
        );
    }

    fn push(dp: &DocsPlus, now: i64) -> PushOutcome {
        let lock = WriteLock::acquire(&dp.cfg.state_dir().unwrap()).unwrap();
        dp.push_analytics(&lock, now)
    }

    #[test]
    fn 状態の変換() {
        // 何も無い
        let s = from_push_state(true, &PushState::default());
        assert_eq!(s.last_push_status, "not_yet");
        assert!(s.last_push_at.is_none() && s.last_attempt_at.is_none());
        // 成功
        let ok = PushState {
            last_attempt_at_ms: Some(NOW),
            last_success_at_ms: Some(NOW),
            last_outcome: Some("ok".into()),
            ..Default::default()
        };
        let s = from_push_state(true, &ok);
        assert_eq!(s.last_push_status, "ok");
        assert_eq!(s.last_push_at.as_deref(), Some("2026-12-11T12:00:00Z"));
        assert_eq!(s.last_push_error, None);
        // 成功のあとに失敗: 時刻は最後の成功のまま、試みの時刻は新しい
        let failed = PushState {
            last_attempt_at_ms: Some(NOW + 3_600_000),
            last_success_at_ms: Some(NOW),
            last_outcome: Some("failed".into()),
            last_error: Some("権限がありません".into()),
            ..Default::default()
        };
        let s = from_push_state(true, &failed);
        assert_eq!(s.last_push_status, "failed");
        assert_eq!(s.last_push_at.as_deref(), Some("2026-12-11T12:00:00Z"));
        assert_eq!(s.last_attempt_at.as_deref(), Some("2026-12-11T13:00:00Z"));
        assert_eq!(s.last_push_error.as_deref(), Some("権限がありません"));
        // 知らない値は not_yet
        let odd = PushState {
            last_outcome: Some("???".into()),
            ..Default::default()
        };
        assert_eq!(from_push_state(true, &odd).last_push_status, "not_yet");
    }

    #[test]
    fn 記録が無ければ_not_yet_で未_push_は_0() {
        let repo = repo();
        let dp = open(&repo);
        let s = dp.analytics_status();
        assert!(s.enabled);
        assert_eq!(s.last_push_status, "not_yet");
        assert_eq!(s.last_push_at, None);
        assert_eq!(s.last_attempt_at, None);
        assert_eq!(s.unpushed, Some(0));
        assert!(s.warnings.is_empty());
    }

    #[test]
    fn 記録があって_push_前は_not_yet_で未_push_が_1_以上() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md", "ops/oncall.md"]);
        let s = dp.analytics_status();
        assert_eq!(s.last_push_status, "not_yet");
        assert_eq!(s.last_push_at, None);
        assert_eq!(s.unpushed, Some(2));
    }

    #[test]
    fn push_後は_ok_と時刻で未_push_は_0() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        let out = push(&dp, NOW);
        assert!(matches!(out, PushOutcome::Pushed { .. }), "{out:?}");
        let s = dp.analytics_status();
        assert_eq!(s.last_push_status, "ok");
        assert_eq!(s.last_push_at.as_deref(), Some("2026-12-11T12:00:00Z"));
        assert_eq!(s.last_attempt_at.as_deref(), Some("2026-12-11T12:00:00Z"));
        assert_eq!(s.last_push_error, None);
        assert_eq!(s.unpushed, Some(0));
        // push 後に記録が増えたら、その分だけ未 push
        record(&dp, &["ops/oncall.md"]);
        assert_eq!(dp.analytics_status().unpushed, Some(1));
    }

    #[test]
    fn 権限で拒否されると_failed_と理由が出て_記録は未_push_のまま() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        repo.reject_pushes("push は許可されていません");
        let out = push(&dp, NOW);
        assert!(matches!(out, PushOutcome::Failed(_)), "{out:?}");
        let s = dp.analytics_status();
        assert_eq!(s.last_push_status, "failed");
        assert!(
            s.last_push_error
                .as_deref()
                .is_some_and(|m| m.contains("許可されていません")),
            "{s:?}"
        );
        assert_eq!(s.last_push_at, None);
        assert_eq!(s.last_attempt_at.as_deref(), Some("2026-12-11T12:00:00Z"));
        assert!(s.unpushed.is_some_and(|n| n >= 1), "{s:?}");
    }

    #[test]
    fn opt_out_なら_enabled_false_で_git_を見ない() {
        let repo = repo();
        let mut dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        dp.cfg.analytics = false;
        let s = dp.analytics_status();
        assert!(!s.enabled);
        assert_eq!(s.unpushed, None);
        assert_eq!(s.last_push_status, "not_yet");
    }

    #[test]
    fn main_の自分のファイルが壊れていると未_push_は_null() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        repo.push_from_other(
            &[(".docs-plus/analytics/Test-User.json", "{ not json")],
            "bad",
        );
        crate::git::testutil::git(&repo.clone, &["fetch", "origin"]);
        let s = dp.analytics_status();
        assert_eq!(s.unpushed, None);
    }

    #[test]
    fn json_の形() {
        let repo = repo();
        let dp = open(&repo);
        let v = serde_json::to_value(dp.analytics_status()).unwrap();
        assert_eq!(v["enabled"], true);
        assert_eq!(v["last_push_status"], "not_yet");
        assert!(v["last_push_at"].is_null());
        assert_eq!(v["unpushed"], 0);
        assert!(v.get("warnings").is_none());
    }
}
