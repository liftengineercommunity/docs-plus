//! 行動の記録から作る順位の入力（SEARCH_ANALYTICS 6 章）。
//!
//! 直近 30 日の記録から、2 つの表をメモリに作る。
//! - Q の元: 検索語ごとに、その検索から文書を開いた人日
//! - R: 文書ごとに、直近 30 日に開いた人日
//!
//! 人日は（利用者, 日）の組。同じ人日に何度・何語から開いても 1 と数える。AI だけなら 0.5、
//! 人間がいれば 1（足して 1.5 にはしない。D9）。

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;

use crate::app::DocsPlus;

use super::day::{day_index, parse_day_key};
use super::log::{ActorDay, UserLog};
use super::store::read_local;
use super::{AI_WEIGHT, BOOST_CAP, BOOST_Q, BOOST_R, LOCAL_REF, WINDOW_DAYS};

/// 各ヒットに添える、順位に使った行動の値（MCP の `search` の `signals`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct HitSignals {
    /// 今回の検索語をすべて含む過去の検索から、この文書を開いた人日
    pub query_opens: f64,
    /// 直近 30 日にこの文書を開いた人日
    pub reads_30d: f64,
}

/// 検索から開いた 1 件（ある人日・ある検索語・ある文書）。
#[derive(Debug, Clone)]
struct QueryOpen {
    /// 人日の番号（`build` の中で（利用者, 日）ごとに振る）
    person_day: usize,
    path: String,
    /// 保存された検索語の正規形を語に分けたもの
    terms: Vec<String>,
    weight: f64,
}

/// 順位に使う表。記録が無ければ空（倍率は 1.0）。
#[derive(Debug, Clone, Default)]
pub struct Signals {
    reads: HashMap<String, f64>,
    opens: Vec<QueryOpen>,
}

/// その主体がこの日に何か開いているか。
fn opened_any(a: &ActorDay) -> bool {
    !a.open.is_empty() || a.search_open.values().any(|s| !s.is_empty())
}

impl Signals {
    /// 記録（（利用者名, 記録）の並び）から表を作る。`today` は UTC の日番号。
    /// 今日を含む直近 `WINDOW_DAYS` 日だけを数える（今日−29 日は数え、今日−30 日は数えない）。
    pub fn build(logs: &[(String, UserLog)], today: i64) -> Self {
        let oldest = today - (WINDOW_DAYS - 1);
        let mut s = Signals::default();
        let mut next_person_day = 0usize;
        for (_user, log) in logs {
            for (key, day) in &log.days {
                let Some(d) = parse_day_key(key) else {
                    continue;
                };
                if d < oldest || d > today {
                    continue;
                }
                let person_day = next_person_day;
                next_person_day += 1;
                // R: この人日にこの文書を開いた重み（人間 1・AI 0.5 の大きい方）。
                let mut read: HashMap<&str, f64> = HashMap::new();
                for (a, w) in [(&day.human, 1.0), (&day.ai, AI_WEIGHT)] {
                    if !opened_any(a) {
                        continue;
                    }
                    let paths = a
                        .open
                        .iter()
                        .chain(a.search_open.values().flatten())
                        .map(String::as_str);
                    for p in paths {
                        let e = read.entry(p).or_insert(0.0);
                        *e = e.max(w);
                    }
                    for (query, paths) in &a.search_open {
                        let terms: Vec<String> =
                            query.split_whitespace().map(str::to_string).collect();
                        for p in paths {
                            s.opens.push(QueryOpen {
                                person_day,
                                path: p.clone(),
                                terms: terms.clone(),
                                weight: w,
                            });
                        }
                    }
                }
                for (p, w) in read {
                    *s.reads.entry(p.to_string()).or_insert(0.0) += w;
                }
            }
        }
        s
    }

    /// 今回の検索語（`query_key` の正規形）をすべて含む過去の検索から、文書ごとに開いた人日を返す。
    /// 「すべて含む」は語単位（D10）。同じ人日に複数の検索語から開いても 1、人間と AI なら大きい方。
    pub fn query_opens_for(&self, query_key: &str) -> HashMap<String, f64> {
        let want: Vec<&str> = query_key.split_whitespace().collect();
        if want.is_empty() {
            return HashMap::new();
        }
        let mut best: HashMap<(usize, &str), f64> = HashMap::new();
        for o in &self.opens {
            if want.iter().all(|w| o.terms.iter().any(|t| t == w)) {
                let e = best.entry((o.person_day, o.path.as_str())).or_insert(0.0);
                *e = e.max(o.weight);
            }
        }
        let mut out: HashMap<String, f64> = HashMap::new();
        for ((_, path), w) in best {
            *out.entry(path.to_string()).or_insert(0.0) += w;
        }
        out
    }

    /// 直近 30 日にこの文書を開いた人日（無ければ 0）。
    pub fn reads_30d(&self, path: &str) -> f64 {
        self.reads.get(path).copied().unwrap_or(0.0)
    }
}

/// 行動の倍率: `min(2.0, 1 + 0.3 ln(1+Q) + 0.1 ln(1+R))`。Q も R も 0 なら 1.0。
pub fn behavior_boost(q: f64, r: f64) -> f64 {
    (1.0 + BOOST_Q * (1.0 + q.max(0.0)).ln() + BOOST_R * (1.0 + r.max(0.0)).ln()).min(BOOST_CAP)
}

/// 新しさの倍率と行動の倍率を合わせた倍率。合計でも上限（2.0）を超えない（D1）。
pub fn combined_boost(recency: f64, behavior: f64) -> f64 {
    (recency * behavior).min(BOOST_CAP)
}

/// 表のキャッシュ。鍵（ローカル記録の先頭, 今日の日番号）が変わったときだけ作り直す。
#[derive(Default)]
pub struct Cache {
    pub key: Option<(Option<String>, i64)>,
    pub signals: Arc<Signals>,
}

impl DocsPlus {
    /// 順位に使う表を返す。自分のローカルの記録（#28・#29）から作る。
    ///
    /// 鍵（ローカル記録の先頭, 今日）が変わったときだけ読み直す。記録が読めない（壊れている・
    /// git の失敗）ときは warn を出して空の表を返す（検索は止めない。失敗は覚えず、次も試す）。
    /// `[user] analytics = false` なら空の表。
    pub fn ranking_signals(&self, now_ms: i64) -> Arc<Signals> {
        if !self.cfg.analytics {
            return Arc::new(Signals::default());
        }
        let today = day_index(now_ms);
        let tip = self.cfg.git.resolve_commit(LOCAL_REF);
        let Ok(mut cache) = self.analytics().ranking.lock() else {
            tracing::warn!("順位の表のロックが壊れています");
            return Arc::new(Signals::default());
        };
        if cache.key.as_ref() == Some(&(tip, today)) {
            return Arc::clone(&cache.signals);
        }
        match read_local(&self.cfg.git, &self.cfg.user) {
            Ok(local) => {
                // 鍵には読んだ中身の先頭を使う（上で取った先頭との間に記録が書かれても食い違わない）。
                let key = (local.tip, today);
                let user = crate::write::user_slug(&self.cfg.user);
                let signals = Arc::new(Signals::build(&[(user, local.log)], today));
                cache.key = Some(key);
                cache.signals = Arc::clone(&signals);
                signals
            }
            Err(e) => {
                tracing::warn!("検索の順位に使う記録を読めません: {}", e.message);
                Arc::new(Signals::default())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::day::day_key;
    use crate::analytics::{Actor, Event};

    const TODAY: i64 = 20_000;

    fn so(q: &str, p: &str) -> Event {
        Event::SearchOpen {
            query: q.into(),
            path: p.into(),
        }
    }

    fn open(p: &str) -> Event {
        Event::Open { path: p.into() }
    }

    fn log(items: &[(i64, Actor, Event)]) -> (String, UserLog) {
        let mut l = UserLog::new("u");
        for (d, a, e) in items {
            l.add(&day_key(*d), *a, e);
        }
        ("u".into(), l)
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 0.005
    }

    #[test]
    fn boost_matches_design_table() {
        assert!(close(behavior_boost(5.0, 12.0), 1.79));
        assert_eq!(behavior_boost(10.0, 20.0), 2.0);
        assert_eq!(behavior_boost(0.0, 0.0), 1.0);
        assert_eq!(behavior_boost(1000.0, 1000.0), 2.0);
    }

    #[test]
    fn combined_boost_is_capped_at_two() {
        assert_eq!(combined_boost(1.2, 2.0), 2.0);
        assert!(close(combined_boost(1.2, 1.5), 1.8));
        assert_eq!(combined_boost(1.0, 1.0), 1.0);
    }

    #[test]
    fn query_matches_by_whole_terms() {
        let s = Signals::build(
            &[log(&[
                (TODAY, Actor::Human, so("決済", "a.md")),
                (TODAY - 1, Actor::Human, so("エラー 決済", "b.md")),
                (TODAY - 2, Actor::Human, so("エラー", "c.md")),
                (TODAY - 3, Actor::Human, so("決済処理", "d.md")),
            ])],
            TODAY,
        );
        let q = s.query_opens_for("決済");
        assert_eq!(q.get("a.md"), Some(&1.0));
        assert_eq!(q.get("b.md"), Some(&1.0));
        assert_eq!(q.get("c.md"), None);
        // 語単位なので「決済処理」は「決済」に当たらない。
        assert_eq!(q.get("d.md"), None);
        let q = s.query_opens_for("エラー 決済");
        assert_eq!(q.len(), 1);
        assert_eq!(q.get("b.md"), Some(&1.0));
        assert!(s.query_opens_for("").is_empty());
    }

    #[test]
    fn one_person_day_counts_once_per_path() {
        let s = Signals::build(
            &[log(&[
                (TODAY, Actor::Human, so("決済", "a.md")),
                (TODAY, Actor::Human, so("決済 エラー", "a.md")),
                (TODAY, Actor::Human, open("a.md")),
            ])],
            TODAY,
        );
        assert_eq!(s.query_opens_for("決済").get("a.md"), Some(&1.0));
        assert_eq!(s.reads_30d("a.md"), 1.0);
    }

    #[test]
    fn human_and_ai_same_day_is_one_and_ai_only_is_half() {
        let both = Signals::build(
            &[log(&[
                (TODAY, Actor::Human, so("決済", "a.md")),
                (TODAY, Actor::Ai, so("決済", "a.md")),
            ])],
            TODAY,
        );
        assert_eq!(both.query_opens_for("決済").get("a.md"), Some(&1.0));
        assert_eq!(both.reads_30d("a.md"), 1.0);

        let ai = Signals::build(&[log(&[(TODAY, Actor::Ai, so("決済", "a.md"))])], TODAY);
        assert_eq!(ai.query_opens_for("決済").get("a.md"), Some(&0.5));
        assert_eq!(ai.reads_30d("a.md"), 0.5);

        // 別の日・別の利用者は別の人日。
        let two = Signals::build(
            &[
                log(&[
                    (TODAY, Actor::Human, open("a.md")),
                    (TODAY - 1, Actor::Ai, open("a.md")),
                ]),
                log(&[(TODAY, Actor::Ai, open("a.md"))]),
            ],
            TODAY,
        );
        assert_eq!(two.reads_30d("a.md"), 2.0);
        assert_eq!(two.reads_30d("none.md"), 0.0);
    }

    #[test]
    fn window_includes_29_days_ago_not_30() {
        let s = Signals::build(
            &[log(&[
                (TODAY - 29, Actor::Human, so("決済", "in.md")),
                (TODAY - 30, Actor::Human, so("決済", "out.md")),
                (TODAY + 1, Actor::Human, so("決済", "future.md")),
            ])],
            TODAY,
        );
        assert_eq!(s.reads_30d("in.md"), 1.0);
        assert_eq!(s.reads_30d("out.md"), 0.0);
        assert_eq!(s.reads_30d("future.md"), 0.0);
        let q = s.query_opens_for("決済");
        assert!(q.contains_key("in.md") && !q.contains_key("out.md"));
    }

    #[test]
    fn empty_signals_give_neutral_values() {
        let s = Signals::build(&[], TODAY);
        assert_eq!(s.reads_30d("a.md"), 0.0);
        assert!(s.query_opens_for("決済").is_empty());
        assert_eq!(HitSignals::default().reads_30d, 0.0);
    }

    mod ranking {
        use std::io::Write;
        use std::process::{Command, Stdio};

        use super::*;
        use crate::analytics::recorder::RecordOutcome;
        use crate::config::Overrides;
        use crate::git::testutil::{TestRepo, git};

        const NOW: i64 = 1_796_990_400_000; // 2026-12-11T12:00:00Z

        fn open_dp(repo: &TestRepo) -> DocsPlus {
            DocsPlus::open(&Overrides {
                repo: Some(repo.clone.clone()),
                docs_dir: None,
            })
            .unwrap()
        }

        fn repo() -> TestRepo {
            let repo = TestRepo::new();
            repo.commit_files(
                &[(
                    "documents/ops/a.md",
                    "---\ntitle: A\ntags: [ops]\nsummary: s\n---\n本文\n",
                )],
                "docs",
            );
            repo
        }

        fn record(dp: &DocsPlus, now_ms: i64) {
            let ev = vec![Event::SearchOpen {
                query: "デプロイ".into(),
                path: "ops/a.md".into(),
            }];
            let out = dp.record_events(Actor::Ai, ev, now_ms);
            assert!(matches!(out, RecordOutcome::Written(_)), "{out:?}");
        }

        #[test]
        fn no_record_gives_empty_table() {
            let repo = repo();
            let dp = open_dp(&repo);
            let s = dp.ranking_signals(NOW);
            assert_eq!(s.reads_30d("ops/a.md"), 0.0);
            assert!(s.query_opens_for("デプロイ").is_empty());
        }

        #[test]
        fn builds_from_local_log_and_reloads_only_on_change() {
            let repo = repo();
            let dp = open_dp(&repo);
            record(&dp, NOW);
            let s1 = dp.ranking_signals(NOW);
            assert_eq!(s1.reads_30d("ops/a.md"), 0.5);
            assert_eq!(s1.query_opens_for("デプロイ").get("ops/a.md"), Some(&0.5));
            // 変わらなければ同じ表を使い回す。
            let s2 = dp.ranking_signals(NOW + 1000);
            assert!(Arc::ptr_eq(&s1, &s2));
            // 日が変われば作り直す（30 日の窓が動く）。
            let s3 = dp.ranking_signals(NOW + 86_400_000);
            assert!(!Arc::ptr_eq(&s1, &s3));
            assert_eq!(s3.reads_30d("ops/a.md"), 0.5);
            // 記録が増えれば作り直す。
            let before = dp.ranking_signals(NOW);
            let ev = vec![Event::Open {
                path: "ops/b.md".into(),
            }];
            dp.record_events(Actor::Human, ev, NOW);
            let after = dp.ranking_signals(NOW);
            assert!(!Arc::ptr_eq(&before, &after));
            assert_eq!(after.reads_30d("ops/b.md"), 1.0);
            // 30 日たてば消える。
            let far = dp.ranking_signals(NOW + 40 * 86_400_000);
            assert_eq!(far.reads_30d("ops/a.md"), 0.0);
        }

        #[test]
        fn broken_log_gives_empty_table_without_failing() {
            let repo = repo();
            let dp = open_dp(&repo);
            let hash = Command::new("git")
                .arg("-C")
                .arg(&repo.clone)
                .args(["hash-object", "-w", "--stdin"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .and_then(|mut c| {
                    c.stdin.take().unwrap().write_all(b"{ broken")?;
                    c.wait_with_output()
                })
                .unwrap();
            let oid = String::from_utf8_lossy(&hash.stdout).trim().to_string();
            let mk = Command::new("git")
                .arg("-C")
                .arg(&repo.clone)
                .arg("mktree")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .and_then(|mut c| {
                    c.stdin
                        .take()
                        .unwrap()
                        .write_all(format!("100644 blob {oid}\tTest-User.json\n").as_bytes())?;
                    c.wait_with_output()
                })
                .unwrap();
            let tree = String::from_utf8_lossy(&mk.stdout).trim().to_string();
            let commit = git(&repo.clone, &["commit-tree", &tree, "-m", "broken"]);
            git(
                &repo.clone,
                &["update-ref", "refs/heads/docs-plus-analytics", &commit],
            );
            let s = dp.ranking_signals(NOW);
            assert_eq!(s.reads_30d("ops/a.md"), 0.0);
            // 検索は動き、signals は 0 で付く。
            let (r, _) = dp
                .search(&crate::search::SearchParams {
                    query: "本文".into(),
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(r.hits[0].doc.path, "ops/a.md");
            assert_eq!(r.hits[0].signals, Some(HitSignals::default()));
        }
    }
}
