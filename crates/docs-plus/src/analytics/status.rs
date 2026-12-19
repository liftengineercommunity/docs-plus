//! status の analytics の節。
//!
//! push の結果（PushState）と、まだ main に無い記録の件数を、`status` に載せる形にする。
//! push できないことが黙って続くのが一番危険なので、失敗は理由つきで見えるようにする。
//! status は Err にしない。読めない・数えられないものは既定値・null にし、理由を `warnings` に出す。

use serde::Serialize;
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::app::{DocsPlus, iso8601};
use crate::error::Error;

use super::KEEP_DAYS;
use super::day::day_index;
use super::push::{
    PushState, read_main_own_log, read_push_state, sanitize_push_error, user_push_refusal,
};
use super::store::read_local;

#[derive(Debug, Clone, Serialize)]
pub struct AnalyticsStatus {
    /// `[user] analytics = false` のとき false。そのとき git は呼ばず、`unpushed` は null。
    pub enabled: bool,
    /// 最後に記録を main に送れた（Pushed になった）時刻。一度も無ければ null。失敗が続いていても、最後に成功した時刻のまま。
    /// 「送るものが無かった」push では進まない（`last_push_status` は ok でも、この時刻は古いままのことがある）。
    pub last_push_at: Option<String>,
    /// `ok`（push できたことがあり、そのあと失敗していない）・`failed`（最後の試みが失敗）・`not_yet`（まだ push できていない）。
    /// 一度も push できていなければ、送るものが無かった試みがあっても `not_yet`。
    pub last_push_status: &'static str,
    /// URL の資格情報を除いた 1 行の理由。
    pub last_push_error: Option<String>,
    /// 最後に記録を送ろうとした（Pushed か Failed になった）時刻。成否は問わない。
    /// 「送るものが無かった」push では進まない。次の push はここから 1 時間後から。
    pub last_attempt_at: Option<String>,
    /// この docs+ が読み取りの fetch のあとに始めた push が、まだ動いている。status は push の終わりを待たないので、
    /// 動いている間の `last_push_*` は前回までの結果で（失敗が残っていても、いまの push が成功することがある）、
    /// `unpushed` は数えない（null）。結果は次の status に出る。
    pub pushing: bool,
    /// origin の公開ブランチの自分のファイルに、ローカルの記録を比べて足りない件数。
    /// 数えられないとき（origin に公開ブランチが無い・読めない・push しない利用者名・push が動いている間・opt-out）は null。
    /// push が動いている間と opt-out のほかは、数えられない理由が `warnings` に出る。
    pub unpushed: Option<usize>,
    /// 状態を読めない・件数を数えられないなどの理由（1 件 1 行）。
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
            // 保存の前に整えるようになる前の版が書いた理由は、複数行や制御文字、URL の資格情報を含みうるので、読むときにも整える
            s.last_error.as_deref().map(sanitize_push_error)
        } else {
            None
        },
        last_attempt_at: s.last_attempt_at_ms.map(iso8601),
        pushing: false,
        unpushed: None,
        warnings: Vec::new(),
    }
}

/// 端末で行を偽装・並べ替えできる文字か（制御文字 Cc・書式文字 Cf・行区切り Zl・段落区切り Zp）。
fn is_line_breaking_or_format(c: char) -> bool {
    matches!(
        get_general_category(c),
        GeneralCategory::Control
            | GeneralCategory::Format
            | GeneralCategory::LineSeparator
            | GeneralCategory::ParagraphSeparator
    )
}

/// 改行などの制御文字・双方向制御文字・書式文字・行/段落区切りを空白にして 1 行にする
/// （警告は人やファイル名・エラー文を含むため）。
pub fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| {
            if is_line_breaking_or_format(c) {
                ' '
            } else {
                c
            }
        })
        .collect()
}

impl DocsPlus {
    /// push の状況。Err にしない（読めないものは既定値・null に落とし、理由を `warnings` に出す）。
    pub fn analytics_status(&self) -> AnalyticsStatus {
        self.analytics_status_at(crate::state::now_ms())
    }

    /// `analytics_status` の、現在時刻を渡せる版（90 日の切り捨てが時刻で変わるため）。
    pub(crate) fn analytics_status_at(&self, now_ms: i64) -> AnalyticsStatus {
        self.ranking_signals(now_ms);
        self.analytics_status_after_ranking(now_ms)
    }

    /// `analytics_status_at` の、順位の表を直前に作ってある版。警告はその表を作ったときのものを使う。
    /// 表を使う側（status）が同じ表から作るので、警告と表が別の時点のものにならず、表の作り直しも 1 回で済む。
    pub(crate) fn analytics_status_after_ranking(&self, now_ms: i64) -> AnalyticsStatus {
        let mut warnings = Vec::new();
        // push の結果を読む前に調べる。終わっていれば、結果は保存されたあとなので、読む状態は新しい
        let pushing = self.cfg.analytics && self.background_push_running();
        let state = match self.cfg.state_dir() {
            Ok(dir) => read_push_state(&dir).unwrap_or_else(|e| {
                warnings.push(format!(
                    "push の結果を読めないため、まだ push していないものとして出しています（{e}）"
                ));
                PushState::default()
            }),
            Err(e) => {
                warnings.push(format!(
                    "状態フォルダを決められないため、push の結果を読めません（{e}）"
                ));
                PushState::default()
            }
        };
        let mut st = from_push_state(self.cfg.analytics, &state);
        st.pushing = pushing;
        // push の途中は、push が origin の参照を更新するので、数えない
        if self.cfg.analytics && !pushing {
            match self.count_unpushed(now_ms) {
                Ok(n) => st.unpushed = Some(n),
                Err(e) => warnings.push(format!("未 push の件数を数えられません（{e}）")),
            }
        }
        if self.cfg.analytics {
            warnings.extend(self.analytics_warnings().iter().map(|w| one_line(w)));
        }
        // 理由には git の出力などが入るので、push の失敗の理由と同じ整え方で 1 行にする
        st.warnings = warnings.iter().map(|w| sanitize_push_error(w)).collect();
        st
    }

    /// origin の公開ブランチの自分のファイルに無い、ローカルの記録の件数（git は 4 回前後）。
    /// 数えられないとき（origin に公開ブランチが無い・読み込みに失敗した・ファイルが壊れている・
    /// ローカルが読めない・push しない利用者名）は、その理由を Err にする
    /// （git の失敗を「全部未 push」と見せない）。ファイルが本当に無いときだけ空と比べる。
    /// push と同じ規則で、90 日より古い日は数えない。
    /// まだ書かれていない保留分は数えない（ロックを取らず、書き込みもしない）。
    pub(super) fn count_unpushed(&self, now_ms: i64) -> crate::error::Result<usize> {
        // push しない名前（unknown・ASCII 以外など）は、main に自分のファイルが書かれない。`山田 taro` は
        // `taro.json` に、`山田太郎` は `user.json` に落ちて、ほかの人のファイルと比べてしまうので、数えない
        if let Some(reason) = user_push_refusal(&self.cfg.user) {
            return Err(Error::invalid(reason));
        }
        let mut local = read_local(&self.cfg.git, &self.cfg.user)?.log;
        local.prune(day_index(now_ms), KEEP_DAYS);
        let main = read_main_own_log(&self.cfg)?;
        Ok(local.count_missing_from(&main.log))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::log::UserLog;
    use crate::analytics::push::PushOutcome;
    use crate::analytics::{ANALYTICS_DIR, Actor, Event};
    use crate::config::Overrides;
    use crate::git::testutil::{TestRepo, git};
    use crate::write::WriteLock;

    const NOW: i64 = 1_796_990_400_000; // 2026-12-11T12:00:00Z

    #[test]
    fn one_line_replaces_control_bidi_format_and_separators() {
        let s = "a\nb\u{202A}c\u{202E}d\u{2066}e\u{2069}f\u{200B}g\u{2028}h\u{2029}i\u{FEFF}j";
        assert_eq!(one_line(s), "a b c d e f g h i j");
        // 手で並べた一覧から抜けていた書式文字（Cf）も、一般カテゴリで判定するので空白になる
        for c in [
            '\u{08E2}',
            '\u{110BD}',
            '\u{110CD}',
            '\u{13430}',
            '\u{1BCA0}',
            '\u{1BCA3}',
            '\u{1D173}',
            '\u{1D17A}',
            // 制御文字（C1 を含む）・行区切り・段落区切り
            '\u{1b}',
            '\u{9b}',
            '\u{2028}',
            '\u{2029}',
        ] {
            assert_eq!(one_line(&format!("a{c}b")), "a b", "{:?}", c);
        }
        assert_eq!(
            one_line("通常の文 abc.json（理由）"),
            "通常の文 abc.json（理由）"
        );
    }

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
    fn state_conversion() {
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
    fn no_log_is_not_yet_with_zero_unpushed() {
        let repo = repo();
        let dp = open(&repo);
        let s = dp.analytics_status_at(NOW);
        assert!(s.enabled);
        assert_eq!(s.last_push_status, "not_yet");
        assert_eq!(s.last_push_at, None);
        assert_eq!(s.last_attempt_at, None);
        assert_eq!(s.unpushed, Some(0));
        assert!(s.warnings.is_empty());
    }

    #[test]
    fn log_before_push_is_not_yet_with_unpushed() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md", "ops/oncall.md"]);
        let s = dp.analytics_status_at(NOW);
        assert_eq!(s.last_push_status, "not_yet");
        assert_eq!(s.last_push_at, None);
        assert_eq!(s.unpushed, Some(2));
    }

    #[test]
    fn after_push_is_ok_with_time_and_zero_unpushed() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        let out = push(&dp, NOW);
        assert!(matches!(out, PushOutcome::Pushed { .. }), "{out:?}");
        let s = dp.analytics_status_at(NOW);
        assert_eq!(s.last_push_status, "ok");
        assert_eq!(s.last_push_at.as_deref(), Some("2026-12-11T12:00:00Z"));
        assert_eq!(s.last_attempt_at.as_deref(), Some("2026-12-11T12:00:00Z"));
        assert_eq!(s.last_push_error, None);
        assert_eq!(s.unpushed, Some(0));
        // push 後に記録が増えたら、その分だけ未 push
        record(&dp, &["ops/oncall.md"]);
        assert_eq!(dp.analytics_status_at(NOW).unpushed, Some(1));
    }

    #[test]
    fn permission_denied_is_failed_with_reason_and_stays_unpushed() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        repo.reject_pushes("push は許可されていません");
        let out = push(&dp, NOW);
        assert!(matches!(out, PushOutcome::Failed(_)), "{out:?}");
        let s = dp.analytics_status_at(NOW);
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
    fn opt_out_is_enabled_false_without_git() {
        let repo = repo();
        let mut dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        dp.cfg.analytics = false;
        let s = dp.analytics_status_at(NOW);
        assert!(!s.enabled);
        assert_eq!(s.unpushed, None);
        assert_eq!(s.last_push_status, "not_yet");
    }

    #[test]
    fn corrupt_own_file_on_main_gives_null_unpushed() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        repo.push_from_other(
            &[(".docs-plus/analytics/Test-User.json", "{ not json")],
            "bad",
        );
        crate::git::testutil::git(&repo.clone, &["fetch", "origin"]);
        let s = dp.analytics_status_at(NOW);
        assert_eq!(s.unpushed, None);
        // 数えられない理由と、全員分の読み込み（#32）で読めなかった人の警告の 2 つが出る
        assert_eq!(s.warnings.len(), 2, "{s:?}");
        assert!(
            s.warnings[0].starts_with("未 push の件数を数えられません（main の .docs-plus/analytics/Test-User.json を読めないため"),
            "{s:?}"
        );
        assert!(
            s.warnings[1].starts_with(
                "Test-User.json を読めないため、main にある Test-User の記録は使いません"
            ),
            "{s:?}"
        );
    }

    #[test]
    fn missing_public_branch_on_origin_gives_null_unpushed_with_a_warning() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        crate::git::testutil::git(
            &repo.clone,
            &["update-ref", "-d", "refs/remotes/origin/main"],
        );
        let s = dp.analytics_status_at(NOW);
        assert_eq!(s.unpushed, None);
        assert_eq!(
            s.warnings,
            vec!["未 push の件数を数えられません（origin に公開ブランチ main がありません）"]
        );
    }

    #[test]
    fn case_colliding_file_on_main_gives_null_unpushed_with_a_warning() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        repo.push_from_other(
            &[(
                ".docs-plus/analytics/test-user.json",
                "{\"schema\":1,\"user\":\"test-user\",\"days\":{}}\n",
            )],
            "小文字",
        );
        crate::git::testutil::git(&repo.clone, &["fetch", "-q", "origin"]);
        let s = dp.analytics_status_at(NOW);
        assert_eq!(s.unpushed, None);
        assert_eq!(s.warnings.len(), 1, "{s:?}");
        assert!(
            s.warnings[0].starts_with("未 push の件数を数えられません（main に大文字小文字だけ違う記録ファイル（.docs-plus/analytics/test-user.json）"),
            "{s:?}"
        );
    }

    #[test]
    fn unreadable_push_state_is_not_yet_with_a_warning() {
        let repo = repo();
        let dp = open(&repo);
        let state_dir = dp.cfg.state_dir().unwrap();
        let file = state_dir.join(crate::analytics::push::PUSH_STATE_FILE);
        // 壊れているとき
        std::fs::write(&file, "{ not json").unwrap();
        let s = dp.analytics_status_at(NOW);
        assert_eq!(s.last_push_status, "not_yet");
        assert_eq!(s.warnings.len(), 1, "{s:?}");
        assert!(
            s.warnings[0].starts_with(
                "push の結果を読めないため、まだ push していないものとして出しています（analytics-push.json が壊れています"
            ),
            "{s:?}"
        );
        // 読めないとき（ファイルのかわりにフォルダがある）
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let s = dp.analytics_status_at(NOW);
        assert_eq!(s.last_push_status, "not_yet");
        assert_eq!(s.warnings.len(), 1, "{s:?}");
        assert!(
            s.warnings[0].starts_with(
                "push の結果を読めないため、まだ push していないものとして出しています（analytics-push.json を読めません"
            ),
            "{s:?}"
        );
        // ファイルが無いだけなら警告は出ない
        std::fs::remove_dir(&file).unwrap();
        let s = dp.analytics_status_at(NOW);
        assert_eq!(s.last_push_status, "not_yet");
        assert!(s.warnings.is_empty(), "{s:?}");
    }

    #[test]
    fn origin_read_failure_gives_null_unpushed() {
        use crate::analytics::day::{day_index, day_key};
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        // main に自分のファイルを置いてから、その blob を壊す（git が読めない）
        let mut other = UserLog::new("Test-User");
        other.add(
            &day_key(day_index(NOW)),
            Actor::Human,
            &Event::Open {
                path: "ops/oncall.md".into(),
            },
        );
        repo.push_from_other(
            &[(".docs-plus/analytics/Test-User.json", &other.to_json())],
            "x",
        );
        crate::git::testutil::git(&repo.clone, &["fetch", "-q", "origin"]);
        assert_eq!(dp.analytics_status_at(NOW).unpushed, Some(1));
        let base = dp
            .cfg
            .git
            .resolve_commit(&dp.cfg.origin_public_ref())
            .unwrap();
        let entries = dp.cfg.git.ls_tree(&base, ANALYTICS_DIR).unwrap();
        let oid = &entries
            .iter()
            .find(|e| e.path.ends_with("Test-User.json"))
            .unwrap()
            .oid;
        let obj = repo
            .clone
            .join(".git")
            .join("objects")
            .join(&oid[..2])
            .join(&oid[2..]);
        if obj.exists() {
            let mut perm = std::fs::metadata(&obj).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perm.set_readonly(false);
            std::fs::set_permissions(&obj, perm).unwrap();
            std::fs::write(&obj, b"broken").unwrap();
            let s = dp.analytics_status_at(NOW);
            assert_eq!(s.unpushed, None);
            assert_eq!(s.warnings.len(), 1, "{s:?}");
        } else {
            // pack に入っているときは、origin への参照を消して読めない状態にする
            crate::git::testutil::git(
                &repo.clone,
                &["update-ref", "-d", "refs/remotes/origin/main"],
            );
            let s = dp.analytics_status_at(NOW);
            assert_eq!(s.unpushed, None);
            assert_eq!(s.warnings.len(), 1, "{s:?}");
        }
    }

    #[test]
    fn all_unpushed_without_log_dir_on_public_branch() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md", "ops/oncall.md"]);
        // main に自分のファイルが無い（フォルダごと無い）のは「本当に無い」
        assert_eq!(dp.analytics_status_at(NOW).unpushed, Some(2));
    }

    #[test]
    fn days_older_than_90_are_not_counted_unpushed() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/oncall.md"]);
        let dir_now = NOW;
        // 100 日前の記録を足す
        let out = dp.record_events(
            Actor::Human,
            vec![Event::Open {
                path: "ops/release.md".into(),
            }],
            NOW - 100 * 86_400_000,
        );
        assert!(
            matches!(out, super::super::recorder::RecordOutcome::Written(_)),
            "{out:?}"
        );
        // 100 日前の日はローカルの記録に残っていても、数えるのは新しい 1 件だけ
        assert_eq!(dp.analytics_status_at(dir_now).unpushed, Some(1));
        // 時間が進んで、残りも 90 日を過ぎれば 0
        assert_eq!(
            dp.analytics_status_at(NOW + 100 * 86_400_000).unpushed,
            Some(0)
        );
    }

    #[test]
    fn nothing_to_push_after_failure_without_any_push_is_not_yet() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        repo.reject_pushes("権限がありません");
        assert!(matches!(push(&dp, NOW), PushOutcome::Failed(_)));
        assert_eq!(dp.analytics_status_at(NOW).last_push_status, "failed");
        // 権限が戻り、記録が 90 日を過ぎて送るものが無くなると、失敗は消える。一度も push できていないので ok にはならない
        let hook = repo.origin.join("hooks").join("pre-receive");
        std::fs::remove_file(hook).unwrap();
        let later = NOW + 100 * 86_400_000;
        assert_eq!(push(&dp, later), PushOutcome::NothingToPush);
        let s = dp.analytics_status_at(later);
        assert_eq!(s.last_push_status, "not_yet");
        assert_eq!(s.last_push_error, None);
        // 何も送っていないので、時刻は進まない（最後に送ろうとしたのは失敗のとき。成功した時刻は無いまま）
        assert_eq!(s.last_push_at, None);
        assert_eq!(s.last_attempt_at.as_deref(), Some("2026-12-11T12:00:00Z"));
    }

    #[test]
    fn first_get_with_nothing_to_push_is_not_yet_with_unpushed() {
        // 初めての利用者の最初の get は、記録を書く前に push が走る（送るものが無い）
        let repo = repo();
        let dp = open(&repo);
        assert_eq!(push(&dp, NOW), PushOutcome::NothingToPush);
        record(&dp, &["ops/release.md"]);
        let s = dp.analytics_status_at(NOW);
        assert_eq!(s.last_push_status, "not_yet");
        assert_eq!(s.last_push_at, None);
        assert_eq!(s.last_push_error, None);
        assert_eq!(s.unpushed, Some(1));
    }

    #[test]
    fn nothing_to_push_after_a_push_keeps_ok_and_the_push_time() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        assert!(matches!(push(&dp, NOW), PushOutcome::Pushed { .. }));
        let later = NOW + 100 * 86_400_000;
        assert_eq!(push(&dp, later), PushOutcome::NothingToPush);
        let s = dp.analytics_status_at(later);
        assert_eq!(s.last_push_status, "ok");
        assert_eq!(s.last_push_at.as_deref(), Some("2026-12-11T12:00:00Z"));
        assert_eq!(s.last_attempt_at.as_deref(), Some("2026-12-11T12:00:00Z"));
    }

    #[test]
    fn unpushed_is_null_for_names_that_push_refuses() {
        // push しない名前（ASCII 以外・unknown）は、main の自分のファイルが書かれない。
        // `山田 taro` は taro.json に落ちるので、同じ名前の別の人（taro）のファイルと比べてしまう。
        // taro が push した記録（main の taro.json）と同じ内容のローカルの記録がある `山田 taro` は、
        // 比べると 0 件になるが、他人のファイルとの比較なので、件数を出さない
        let shared = repo();
        git(&shared.clone, &["config", "user.name", "taro"]);
        let taro = open(&shared);
        record(&taro, &["ops/release.md", "ops/oncall.md"]);
        assert!(matches!(push(&taro, NOW), PushOutcome::Pushed { .. }));
        git(&shared.clone, &["config", "user.name", "山田 taro"]);
        let dp = open(&shared);
        assert_eq!(dp.cfg.user, "山田 taro");
        assert_eq!(dp.analytics_status_at(NOW).unpushed, None);
        // 近い入力: ASCII の名前（taro）は今までどおり数える
        git(&shared.clone, &["config", "user.name", "taro"]);
        assert_eq!(open(&shared).analytics_status_at(NOW).unpushed, Some(0));
        // ほかの push しない名前も null
        for name in ["山田太郎", "unknown"] {
            let repo = repo();
            git(&repo.clone, &["config", "user.name", name]);
            repo.push_from_other(
                &[(
                    ".docs-plus/analytics/taro.json",
                    "{\"schema\":1,\"user\":\"taro\",\"days\":{}}\n",
                )],
                "taro",
            );
            git(&repo.clone, &["fetch", "-q", "origin"]);
            let dp = open(&repo);
            assert_eq!(dp.cfg.user, name);
            record(&dp, &["ops/release.md", "ops/oncall.md"]);
            let s = dp.analytics_status_at(NOW);
            assert_eq!(s.unpushed, None, "{name}: {s:?}");
            // 数えられない理由は、push が出す理由と同じ文（利用者名の設定を直す案内を含む）で 1 行出る
            assert_eq!(s.warnings.len(), 1, "{name}: {s:?}");
            assert!(
                s.warnings[0].starts_with("未 push の件数を数えられません（利用者名"),
                "{name}: {s:?}"
            );
            assert!(s.warnings[0].contains("[user] name"), "{name}: {s:?}");
        }
    }

    fn alice_json() -> String {
        let mut l = UserLog::new("alice");
        l.add(
            &crate::analytics::day::day_key(day_index(NOW)),
            Actor::Human,
            &Event::Open {
                path: "ops/release.md".into(),
            },
        );
        l.to_json()
    }

    #[test]
    fn corrupt_bob_goes_to_warnings_and_alice_is_used() {
        let repo = repo();
        repo.commit_files(
            &[
                (".docs-plus/analytics/alice.json", &alice_json()),
                (".docs-plus/analytics/bob.json", "{ broken"),
            ],
            "team",
        );
        let dp = open(&repo);
        let s = dp.analytics_status_at(NOW);
        assert_eq!(s.warnings.len(), 1, "{:?}", s.warnings);
        assert!(s.warnings[0].contains("bob.json"), "{:?}", s.warnings);
        assert!(s.warnings.iter().all(|w| !w.contains('\n')));
        // alice の記録は使われる
        assert_eq!(dp.ranking_signals(NOW).reads_30d("ops/release.md"), 1.0);
        // 検索は壊れた記録があっても結果を返す
        let r = dp
            .search(&crate::search::SearchParams {
                query: "本文".into(),
                ..Default::default()
            })
            .unwrap()
            .0;
        assert!(!r.hits.is_empty());
        // 警告は status の JSON にも出る
        let v = serde_json::to_value(&s).unwrap();
        assert!(v["warnings"][0].as_str().unwrap().contains("bob.json"));
    }

    #[test]
    fn knowledge_gaps_count_team_and_own_local_records() {
        let repo = repo();
        let yesterday = crate::analytics::day::day_key(day_index(NOW) - 1);
        repo.commit_files(
            &[(
                ".docs-plus/analytics/alice.json",
                &UserLog::with_zero_queries("alice", &yesterday, &["カナリア", "ひとり"]).to_json(),
            )],
            "alice",
        );
        let mut dp = open(&repo);
        // 自分のまだ push していない記録も数える。alice と別の人・別の日に探した「カナリア」で 2 人日になる
        let out = dp.record_events(
            Actor::Human,
            vec![Event::Zero {
                query: "カナリア".into(),
            }],
            NOW,
        );
        assert!(
            matches!(out, super::super::recorder::RecordOutcome::Written(_)),
            "{out:?}"
        );
        let v = serde_json::to_value(dp.ranking_signals(NOW).zero_queries()).unwrap();
        assert_eq!(
            v,
            serde_json::json!([{ "query": "カナリア", "person_days": 2.0 }])
        );
        // opt-out では出さない
        dp.cfg.analytics = false;
        assert!(dp.ranking_signals(NOW).zero_queries().is_empty());
    }

    #[test]
    fn warnings_empty_without_issues_and_on_opt_out() {
        let repo = repo();
        repo.commit_files(&[(".docs-plus/analytics/alice.json", &alice_json())], "a");
        let mut dp = open(&repo);
        assert!(dp.analytics_status_at(NOW).warnings.is_empty());
        repo.commit_files(&[(".docs-plus/analytics/bob.json", "{ broken")], "b");
        dp.cfg.analytics = false;
        assert!(dp.analytics_status_at(NOW).warnings.is_empty());
    }

    #[test]
    fn warnings_are_single_line() {
        assert_eq!(one_line("a\nb\r\nc\td"), "a b  c d");
        assert_eq!(one_line("bob.json を読めません"), "bob.json を読めません");
    }

    /// 名前を変える前に取った記録は、新しい名前では読まれず、送られない。受け入れた制限なので、
    /// 案内（`user_push_refusal` の文）が、このことと残っている場所を利用者に伝える
    #[test]
    fn records_saved_under_the_old_name_are_not_sent_after_renaming() {
        let repo = repo();
        git(&repo.clone, &["config", "user.name", "unknown"]);
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        let before = dp.analytics_status_at(NOW);
        assert_eq!(before.unpushed, None);
        // 案内は、名前を変えたあとの記録の行き先まで、切れずに出す
        assert!(
            before.warnings[0].ends_with(
                "名前を変える前の記録は、ローカルの docs-plus-analytics ブランチの unknown.json に残りますが、新しい名前では読まれず、送られません）"
            ),
            "{before:?}"
        );
        let old_file = super::super::store::user_file("unknown");

        git(&repo.clone, &["config", "user.name", "alice"]);
        let dp = open(&repo);
        assert_eq!(dp.cfg.user, "alice");
        assert_eq!(dp.analytics_status_at(NOW).unpushed, Some(0));
        assert_eq!(push(&dp, NOW), PushOutcome::NothingToPush);
        let files = git(
            &repo.clone,
            &["ls-tree", "--name-only", "docs-plus-analytics"],
        );
        assert_eq!(files.trim(), old_file);
    }

    #[test]
    fn json_shape() {
        let repo = repo();
        let dp = open(&repo);
        let v = serde_json::to_value(dp.analytics_status_at(NOW)).unwrap();
        assert_eq!(v["enabled"], true);
        assert_eq!(v["last_push_status"], "not_yet");
        assert!(v["last_push_at"].is_null());
        assert_eq!(v["unpushed"], 0);
        assert_eq!(v["pushing"], false);
        assert!(v.get("warnings").is_none());
    }
}
