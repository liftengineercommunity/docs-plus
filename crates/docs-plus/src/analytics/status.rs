//! status の analytics の節（#33）。
//!
//! push の結果（PushState、#31）と、まだ main に無い記録の件数を、`status` に載せる形にする。
//! push できないことが黙って続くのが一番危険なので、失敗は理由つきで見えるようにする（SPEC 原則 7）。
//! status は Err にしない。数えられないものは null にする。

use serde::Serialize;

use crate::app::{DocsPlus, iso8601};

use super::day::day_index;
use super::log::UserLog;
use super::push::{PushState, load_push_state, sanitize_push_error, user_push_refusal};
use super::store::{read_local, user_file};
use super::{ANALYTICS_DIR, KEEP_DAYS};

/// `status` の `analytics`。
#[derive(Debug, Clone, Serialize)]
pub struct AnalyticsStatus {
    /// 記録を取っているか（`[user] analytics = false` なら false）。
    pub enabled: bool,
    /// 最後に記録を main に送れた（Pushed になった）時刻。一度も無ければ null。失敗が続いていても、最後に成功した時刻のまま。
    /// 「送るものが無かった」push では進まない（`last_push_status` は ok でも、この時刻は古いままのことがある）。
    pub last_push_at: Option<String>,
    /// `ok`（最後の試みが成功、または送るものが無かった）・`failed`（最後の試みが失敗）・`not_yet`（まだ push していない）。
    pub last_push_status: &'static str,
    /// `failed` のときの理由。
    pub last_push_error: Option<String>,
    /// 最後に記録を送ろうとした（Pushed か Failed になった）時刻。成否は問わない。
    /// 「送るものが無かった」push では進まない。次の push はここから 1 時間後から。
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
            s.last_error.as_deref().map(sanitize_push_error)
        } else {
            None
        },
        last_attempt_at: s.last_attempt_at_ms.map(iso8601),
        unpushed: None,
        warnings: Vec::new(),
    }
}

/// 端末で行を偽装・並べ替えできる文字か（制御文字のほか、書式文字 Cf と行・段落区切り）。
/// 依存クレートを足さないため、Unicode の Cf と Zl・Zp の主な範囲を自前で並べる。
fn is_line_breaking_or_format(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{0600}'..='\u{0605}'
                | '\u{061C}'
                | '\u{06DD}'
                | '\u{070F}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{E0001}'
                | '\u{E0020}'..='\u{E007F}'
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
    /// push の状況。Err にしない（読めないものは既定値・null に落とす）。
    pub fn analytics_status(&self) -> AnalyticsStatus {
        self.analytics_status_at(crate::state::now_ms())
    }

    /// `analytics_status` の、現在時刻を渡せる版（90 日の切り捨てが時刻で変わるため）。
    pub(crate) fn analytics_status_at(&self, now_ms: i64) -> AnalyticsStatus {
        let state = match self.cfg.state_dir() {
            Ok(dir) => load_push_state(&dir),
            Err(_) => PushState::default(),
        };
        let mut st = from_push_state(self.cfg.analytics, &state);
        if self.cfg.analytics {
            st.unpushed = self.count_unpushed(now_ms);
            // 順位の表を作って、読めなかった人の警告を得る（全員分は origin のツリーが変わったときだけ
            // 読み直す。キャッシュが当たれば git は 3 回まで。ツリー ID に 2 回・ローカルの先頭に 1 回）。
            let _ = self.ranking_signals(now_ms);
            st.warnings = self
                .analytics_warnings()
                .iter()
                .map(|w| one_line(w))
                .collect();
        }
        st
    }

    /// origin の公開ブランチの自分のファイルに無い、ローカルの記録の件数（git は 4 回前後）。
    /// origin に公開ブランチが無い・読み込みに失敗した・ファイルが壊れている・ローカルが読めない・
    /// push しない利用者名（unknown・ASCII 以外など）のときは None
    /// （git の失敗を「全部未 push」と見せない）。ファイルが本当に無いときだけ空と比べる。
    /// push と同じ規則で、90 日より古い日は数えない。
    /// まだ書かれていない保留分は数えない（ロックを取らず、書き込みもしない）。
    fn count_unpushed(&self, now_ms: i64) -> Option<usize> {
        // push しない名前（unknown・ASCII 以外など）は、main に自分のファイルが書かれない。`山田 taro` は
        // `taro.json` に、`山田太郎` は `user.json` に落ちて、ほかの人のファイルと比べてしまうので、数えない
        if user_push_refusal(&self.cfg.user).is_some() {
            return None;
        }
        let git = &self.cfg.git;
        let mut local = read_local(git, &self.cfg.user).ok()?.log;
        local.prune(day_index(now_ms), KEEP_DAYS);
        let base = git.resolve_commit(&self.cfg.origin_public_ref())?;
        let file = format!("{ANALYTICS_DIR}/{}", user_file(&self.cfg.user));
        let entries = git.ls_tree(&base, ANALYTICS_DIR).ok()?;
        let oid = entries
            .iter()
            .find(|e| e.path == file && e.is_file())
            .map(|e| e.oid.clone());
        let remote = match oid {
            None => UserLog::new(&crate::write::user_slug(&self.cfg.user)),
            Some(oid) => {
                let blobs = git.read_blobs(std::slice::from_ref(&oid)).ok()?;
                UserLog::parse(blobs.get(&oid)?).ok()?
            }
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
    use crate::git::testutil::{TestRepo, git};
    use crate::write::WriteLock;

    const NOW: i64 = 1_796_990_400_000; // 2026-12-11T12:00:00Z

    #[test]
    fn one_line_replaces_control_bidi_format_and_separators() {
        let s = "a\nb\u{202A}c\u{202E}d\u{2066}e\u{2069}f\u{200B}g\u{2028}h\u{2029}i\u{FEFF}j";
        assert_eq!(one_line(s), "a b c d e f g h i j");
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
            assert_eq!(dp.analytics_status_at(NOW).unpushed, None);
        } else {
            // pack に入っているときは、origin への参照を消して読めない状態にする
            crate::git::testutil::git(
                &repo.clone,
                &["update-ref", "-d", "refs/remotes/origin/main"],
            );
            assert_eq!(dp.analytics_status_at(NOW).unpushed, None);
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
    fn ok_after_nothing_to_push() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, &["ops/release.md"]);
        repo.reject_pushes("権限がありません");
        assert!(matches!(push(&dp, NOW), PushOutcome::Failed(_)));
        assert_eq!(dp.analytics_status_at(NOW).last_push_status, "failed");
        // 権限が戻り、記録が 90 日を過ぎて送るものが無くなると、NothingToPush で ok に戻る
        let hook = repo.origin.join("hooks").join("pre-receive");
        std::fs::remove_file(hook).unwrap();
        let later = NOW + 100 * 86_400_000;
        assert_eq!(push(&dp, later), PushOutcome::NothingToPush);
        let s = dp.analytics_status_at(later);
        assert_eq!(s.last_push_status, "ok");
        assert_eq!(s.last_push_error, None);
        // 何も送っていないので、時刻は進まない（最後に送ろうとしたのは失敗のとき。成功した時刻は無いまま）
        assert_eq!(s.last_push_at, None);
        assert_eq!(s.last_attempt_at.as_deref(), Some("2026-12-11T12:00:00Z"));
    }

    #[test]
    fn unpushed_is_null_for_names_that_push_refuses() {
        // push しない名前（ASCII 以外・unknown）は、main の自分のファイルが書かれない。
        // `山田 taro` は taro.json に落ちるので、同じ名前の別の人（taro）のファイルと比べてしまう。
        // taro が push した記録（main の taro.json）と同じ内容のローカルの記録がある `山田 taro` は、0 件と数えてしまっていた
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

    #[test]
    fn json_shape() {
        let repo = repo();
        let dp = open(&repo);
        let v = serde_json::to_value(dp.analytics_status_at(NOW)).unwrap();
        assert_eq!(v["enabled"], true);
        assert_eq!(v["last_push_status"], "not_yet");
        assert!(v["last_push_at"].is_null());
        assert_eq!(v["unpushed"], 0);
        assert!(v.get("warnings").is_none());
    }
}
