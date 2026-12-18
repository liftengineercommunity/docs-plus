//! 行動の記録から作る順位の入力（SEARCH_ANALYTICS 6 章）。
//!
//! 直近 30 日の記録から、3 つの表をメモリに作る。
//! - Q の元: 検索語ごとに、その検索から文書を開いた人日
//! - R: 文書ごとに、直近 30 日に開いた人日
//! - 0 件だった語: 検索語ごとに、0 件だった人日（順位には使わず、`status` に出す）
//!
//! 人日は（利用者, 日）の組。同じ人日に何度・何語から開いても 1 と数える。AI だけなら 0.5、
//! 人間がいれば 1（足して 1.5 にはしない。D9）。

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;

use crate::app::DocsPlus;

use super::day::{day_index, parse_day_key};
use super::link::query_key;
use super::log::{ActorDay, UserLog};
use super::store::read_local;
use super::team::{TeamLogs, read_team};
use super::{AI_WEIGHT, ANALYTICS_DIR, BOOST_CAP, BOOST_Q, BOOST_R, LOCAL_REF, WINDOW_DAYS};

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

/// 0 件だった語を一覧に出す、人日の下限。AI だけの日は 0.5 なので、AI だけなら 4 人日分が要る。
pub const ZERO_QUERY_MIN_PERSON_DAYS: f64 = 2.0;
/// 0 件だった語を一覧に出す、人数の下限。1 人が毎日探しているだけの語は、チームの穴ではなくその人の用事かもしれない。
pub const ZERO_QUERY_MIN_USERS: usize = 2;
/// 一覧の長さの上限。目安で、測ってはいない。上限を決めずに全部出すと status が長くなりすぎるが、
/// 何件まで出せば足りるかを決める材料は無い（人日の多い順なので、切れるのは少ない語のほう）。
pub const ZERO_QUERIES_MAX: usize = 20;

/// ある語が 0 件だった記録の集計。
#[derive(Debug, Clone, Copy, Default)]
struct ZeroTally {
    /// 探した人の数（利用者ごとに 1）
    users: usize,
    person_days: f64,
}

/// 直近 30 日で 0 件だった語（知識の穴の候補）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ZeroQuery {
    pub query: String,
    /// この語で 0 件だった人日（人間 1・AI 0.5）
    pub person_days: f64,
}

/// 順位に使う表。記録が無ければ空（倍率は 1.0）。
#[derive(Debug, Clone, Default)]
pub struct Signals {
    reads: HashMap<String, f64>,
    opens: Vec<QueryOpen>,
    /// 検索語（正規形）→ 0 件だった人数と人日
    zero: HashMap<String, ZeroTally>,
}

/// その主体がこの日に何か開いているか。
fn opened_any(a: &ActorDay) -> bool {
    !a.open.is_empty() || a.search_open.values().any(|s| !s.is_empty())
}

impl Signals {
    /// 記録（（利用者名, 記録）の並び）から表を作る。`today` は UTC の日番号。
    /// 今日を含む直近 `WINDOW_DAYS` 日だけを数える（今日−29 日は数え、今日−30 日は数えない）。
    pub fn build(logs: &[(String, UserLog)], today: i64) -> Self {
        Self::build_from(logs.iter().map(|(_, l)| l), today)
    }

    /// `build` と同じ。記録を 1 人 1 つずつ渡す（同じ人を 2 回渡すと別の人として数える）。
    fn build_from<'a>(logs: impl IntoIterator<Item = &'a UserLog>, today: i64) -> Self {
        let oldest = today - (WINDOW_DAYS - 1);
        let mut s = Signals::default();
        let mut next_person_day = 0usize;
        for log in logs {
            // この人が 0 件だった語（正規形）→ 人日
            let mut zero_of_user: HashMap<&str, f64> = HashMap::new();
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
                let mut zero: HashMap<&str, f64> = HashMap::new();
                for (a, w) in [(&day.human, 1.0), (&day.ai, AI_WEIGHT)] {
                    for q in &a.zero {
                        let e = zero.entry(q).or_insert(0.0);
                        *e = e.max(w);
                    }
                }
                for (q, w) in zero {
                    *zero_of_user.entry(q).or_insert(0.0) += w;
                }
            }
            for (q, days) in zero_of_user {
                let t = s.zero.entry(q.to_string()).or_default();
                t.users += 1;
                t.person_days += days;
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

    /// 0 件だった人数と人日がどちらも下限以上の語を、人日の多い順（同じなら語の順）に上限まで返す。
    pub fn zero_queries(&self) -> Vec<ZeroQuery> {
        let mut out: Vec<ZeroQuery> = self
            .zero
            .iter()
            .filter(|&(q, t)| {
                // main の記録は手で書き換えられうる。保存してよい語の形のものだけを出す
                t.users >= ZERO_QUERY_MIN_USERS
                    && t.person_days >= ZERO_QUERY_MIN_PERSON_DAYS
                    && query_key(q).as_deref() == Some(q.as_str())
            })
            .map(|(q, t)| ZeroQuery {
                query: q.clone(),
                person_days: t.person_days,
            })
            .collect();
        out.sort_by(|a, b| {
            b.person_days
                .total_cmp(&a.person_days)
                .then_with(|| a.query.cmp(&b.query))
        });
        out.truncate(ZERO_QUERIES_MAX);
        out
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

/// 表のキャッシュの鍵（origin の公開ブランチの analytics のツリー ID, ローカル記録の先頭, 今日の日番号）。
type CacheKey = (Option<String>, Option<String>, i64);

/// 表のキャッシュ。鍵が変わったときだけ作り直す。警告（読めなかった人）も一緒に持つ。
#[derive(Default)]
pub struct Cache {
    pub key: Option<CacheKey>,
    pub signals: Arc<Signals>,
    pub warnings: Vec<String>,
    /// 全員分の記録と、それを読んだ origin の analytics のツリー ID。ツリーが同じなら読み直さない
    /// （自分のローカルの記録や日付だけが変わったときは、これと自分の分から表を作り直す）。
    pub team: Option<(Option<String>, Arc<TeamLogs>)>,
}

impl DocsPlus {
    /// 順位に使う表を返す。origin の公開ブランチにある全員分の記録と、自分のローカルの記録
    /// （まだ push していない分を含む）から作る。
    ///
    /// 鍵（origin の analytics のツリー ID, ローカル記録の先頭, 今日）が変わったときだけ作り直す。
    /// 全員分はツリー ID が変わったときだけ読み直す（ローカルの記録や日付だけが変われば、覚えている
    /// 全員分を使う）。自分のファイル名の分は main の分とローカルの和集合にする（同じ記録を二重に数えない）。
    /// 壊れた人・未知の schema の人はその人だけ使わず、警告に残す（`analytics_warnings`）。
    /// 読めない（git の失敗・ローカルの記録が壊れている）ときは warn を出し、読めた分だけで表を作る。
    /// その結果は覚えず、次も試す。`[user] analytics = false` なら空の表。
    pub fn ranking_signals(&self, now_ms: i64) -> Arc<Signals> {
        if !self.cfg.analytics {
            return Arc::new(Signals::default());
        }
        let today = day_index(now_ms);
        let git = &self.cfg.git;
        let origin_ref = self.cfg.origin_public_ref();
        // 読めなかった理由（キャッシュせず、警告に残す）
        let mut failures: Vec<String> = Vec::new();
        // ツリーを探す git の失敗は「フォルダが無い」と取り違えない。
        let tree = git.tree_at(&origin_ref, ANALYTICS_DIR).unwrap_or_else(|e| {
            tracing::warn!("全員分の検索の記録を探せません: {}", e.message);
            failures.push(format!("全員分の記録を読めません（{}）", e.message));
            None
        });
        let tree_failed = !failures.is_empty();
        let tip = git.resolve_commit(LOCAL_REF);
        let Ok(mut cache) = self.analytics().ranking.lock() else {
            tracing::warn!("順位の表のロックが壊れています");
            return Arc::new(Signals::default());
        };
        if !tree_failed
            && cache
                .key
                .as_ref()
                .is_some_and(|(t, l, d)| *t == tree && *l == tip && *d == today)
        {
            return Arc::clone(&cache.signals);
        }
        // 全員分（origin の公開ブランチが無い・analytics が無ければ空）。ツリーが覚えているものと
        // 同じなら読み直さない。
        let cached_team = cache
            .team
            .as_ref()
            .filter(|(t, _)| !tree_failed && *t == tree)
            .map(|(_, logs)| Arc::clone(logs));
        let team = match cached_team {
            Some(team) => team,
            None => {
                let mut team_failed = tree_failed;
                let team = if tree.is_some() {
                    read_team(git, &origin_ref).unwrap_or_else(|e| {
                        tracing::warn!("全員分の検索の記録を読めません: {}", e.message);
                        failures.push(format!("全員分の記録を読めません（{}）", e.message));
                        team_failed = true;
                        TeamLogs::default()
                    })
                } else {
                    TeamLogs::default()
                };
                let team = Arc::new(team);
                // 鍵に取ったツリーと読んだツリーが違えば（その間に fetch された等）覚えない。
                cache.team =
                    (!team_failed && team.tree == tree).then(|| (tree.clone(), Arc::clone(&team)));
                team
            }
        };
        // 自分の分: main の分とローカルの和集合
        let slug = crate::write::user_slug(&self.cfg.user);
        let mut local_tip = None;
        let local = match read_local(git, &self.cfg.user) {
            Ok(l) => {
                local_tip = l.tip;
                Some(l.log)
            }
            Err(e) => {
                tracing::warn!("検索の順位に使う記録を読めません: {}", e.message);
                failures.push(format!("ローカルの記録を読めません（{}）", e.message));
                None
            }
        };
        // 鍵は読んだ中身に合わせる。ローカルは read_local が返した先頭を使い、全員分は上で取ったツリーと
        // 読んだツリーが違えば（その間に fetch された等）覚えない。鍵と中身が食い違ったまま当たらないように。
        let ok = failures.is_empty() && team.tree == tree;
        let key = (tree, local_tip, today);
        // ファイル名の完全一致（`<slug>.json`）。大文字小文字だけ違う別人とは混ぜない。
        let mine = local.map(|local| match team.logs.iter().find(|(u, _)| *u == slug) {
            Some((_, on_main)) => {
                let mut merged = on_main.clone();
                merged.union_with(&local);
                merged
            }
            None => local,
        });
        let others = team
            .logs
            .iter()
            .filter(|(u, _)| mine.is_none() || *u != slug)
            .map(|(_, l)| l);
        let signals = Arc::new(Signals::build_from(others.chain(mine.as_ref()), today));
        let mut warnings = team.warnings.clone();
        warnings.extend(failures);
        if ok {
            cache.key = Some(key);
            cache.signals = Arc::clone(&signals);
        } else {
            cache.key = None;
        }
        cache.warnings = warnings;
        signals
    }

    /// 順位の表を作るときに読めなかったものについての警告（1 件 1 行）。全員分の記録で読めなかった人
    /// （1 人 1 行）と、読めなかった理由（git の失敗・ローカルの記録が壊れている）。
    /// 直近の `ranking_signals` で読んだ結果。まだ読んでいない・opt-out のときは空。
    pub fn analytics_warnings(&self) -> Vec<String> {
        if !self.cfg.analytics {
            return Vec::new();
        }
        self.analytics()
            .ranking
            .lock()
            .map(|c| c.warnings.clone())
            .unwrap_or_default()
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

    fn zero(q: &str) -> Event {
        Event::Zero { query: q.into() }
    }

    fn zq(query: &str, person_days: f64) -> ZeroQuery {
        ZeroQuery {
            query: query.into(),
            person_days,
        }
    }

    #[test]
    fn zero_query_needs_two_people_and_two_person_days() {
        let s = Signals::build(
            &[
                log(&[
                    (TODAY, Actor::Human, zero("カナリア")),
                    (TODAY, Actor::Human, zero("ひとり")),
                    // 同じ人が別の日に探しても人日は増える（が、1 人のまま）
                    (TODAY - 1, Actor::Human, zero("ひとり")),
                ]),
                log(&[(TODAY - 5, Actor::Human, zero("カナリア"))]),
            ],
            TODAY,
        );
        assert_eq!(s.zero_queries(), vec![zq("カナリア", 2.0)]);
    }

    #[test]
    fn zero_query_by_one_ai_user_over_many_days_is_not_listed() {
        let days = (0..4)
            .map(|i| (TODAY - i, Actor::Ai, zero("機械")))
            .collect::<Vec<_>>();
        assert!(
            Signals::build(&[log(&days)], TODAY)
                .zero_queries()
                .is_empty()
        );
    }

    #[test]
    fn zero_query_weights_follow_person_days() {
        // 同じ人日に人間と AI の両方なら 1（足して 1.5 にはしない）
        let both_in_one_day = (0..2)
            .map(|_| {
                log(&[
                    (TODAY, Actor::Human, zero("両方")),
                    (TODAY, Actor::Ai, zero("両方")),
                ])
            })
            .collect::<Vec<_>>();
        assert_eq!(
            Signals::build(&both_in_one_day, TODAY).zero_queries(),
            vec![zq("両方", 2.0)]
        );
        // 別の日に人間と AI が 1 回ずつなら 1.5 で足りない
        let mixed = [
            log(&[(TODAY, Actor::Human, zero("混ぜる"))]),
            log(&[(TODAY - 1, Actor::Ai, zero("混ぜる"))]),
        ];
        assert!(Signals::build(&mixed, TODAY).zero_queries().is_empty());
        // AI だけの日は 0.5。2 人が 1 日ずつ（1.0）や 3 人日分（1.5）では足りず、4 人日分で 2
        let ai_days = |per_user: &[i64]| {
            let logs = per_user
                .iter()
                .map(|&n| {
                    log(&(0..n)
                        .map(|i| (TODAY - i, Actor::Ai, zero("機械")))
                        .collect::<Vec<_>>())
                })
                .collect::<Vec<_>>();
            Signals::build(&logs, TODAY).zero_queries()
        };
        assert!(ai_days(&[1, 1]).is_empty());
        assert!(ai_days(&[2, 1]).is_empty());
        assert_eq!(ai_days(&[2, 2]), vec![zq("機械", 2.0)]);
    }

    #[test]
    fn zero_query_by_two_people_on_one_day_each_is_listed() {
        let logs = [
            log(&[(TODAY, Actor::Human, zero("カナリア"))]),
            log(&[(TODAY, Actor::Human, zero("カナリア"))]),
        ];
        assert_eq!(
            Signals::build(&logs, TODAY).zero_queries(),
            vec![zq("カナリア", 2.0)]
        );
    }

    #[test]
    fn zero_query_window_includes_29_days_ago_not_30_or_future() {
        let day = |d| log(&[(d, Actor::Human, zero("カナリア"))]);
        let at = |a, b| Signals::build(&[day(a), day(b)], TODAY).zero_queries();
        assert_eq!(at(TODAY, TODAY - 29), vec![zq("カナリア", 2.0)]);
        assert!(at(TODAY, TODAY - 30).is_empty());
        assert!(at(TODAY, TODAY + 1).is_empty());
    }

    #[test]
    fn zero_queries_are_sorted_by_person_days_then_query_and_capped() {
        let mut items = vec![];
        // 22 語。2 人日が 20 語と、4 人日が 1 語、1 人日が 1 語
        for i in 0..20 {
            for d in 0..2 {
                items.push((TODAY - d, Actor::Human, zero(&format!("語{i:02}"))));
            }
        }
        for d in 0..4 {
            items.push((TODAY - d, Actor::Human, zero("多い")));
        }
        items.push((TODAY, Actor::Human, zero("少ない")));
        // 2 人が同じものを探している（人日はその 2 倍）
        let list = Signals::build(&[log(&items), log(&items)], TODAY).zero_queries();
        assert_eq!(list.len(), 20);
        assert_eq!(list[0], zq("多い", 8.0));
        assert_eq!(list[1], zq("語00", 4.0));
        assert_eq!(list[19], zq("語18", 4.0));
    }

    #[test]
    fn hand_edited_zero_queries_that_could_not_have_been_saved_are_not_listed() {
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let mut items = vec![];
        for q in [
            token.as_str(),
            "決済 エラー",
            "[api] カナリア",
            "あ".repeat(65).as_str(),
        ] {
            for d in 0..2 {
                items.push((TODAY - d, Actor::Human, zero(q)));
            }
        }
        // 正規形（語を並べ替えたもの）の「エラー 決済」だけが出る
        for d in 0..2 {
            items.push((TODAY - d, Actor::Human, zero("エラー 決済")));
        }
        assert_eq!(
            Signals::build(&[log(&items), log(&items)], TODAY).zero_queries(),
            vec![zq("エラー 決済", 4.0)]
        );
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

        fn today_key() -> String {
            day_key(day_index(crate::state::now_ms()))
        }

        fn alice_json(user: &str, query: &str, path: &str) -> String {
            let mut l = UserLog::new(user);
            l.add(
                &today_key(),
                Actor::Human,
                &Event::SearchOpen {
                    query: query.into(),
                    path: path.into(),
                },
            );
            l.add(
                &today_key(),
                Actor::Human,
                &Event::Open { path: path.into() },
            );
            l.to_json()
        }

        fn team_repo() -> TestRepo {
            let repo = TestRepo::new();
            let doc = |t: &str| {
                format!("---\ntitle: {t}\ntags: [ops]\nsummary: s\n---\nデプロイの手順\n")
            };
            repo.commit_files(
                &[
                    ("documents/ops/a-other.md", &doc("手順 A")),
                    ("documents/ops/release.md", &doc("手順 R")),
                ],
                "docs",
            );
            repo
        }

        fn search_deploy(dp: &DocsPlus) -> crate::search::SearchResult {
            dp.search(&crate::search::SearchParams {
                query: "デプロイ".into(),
                ..Default::default()
            })
            .unwrap()
            .0
        }

        fn score_of(dp: &DocsPlus, path: &str) -> f64 {
            let r = search_deploy(dp);
            r.hits.iter().find(|h| h.doc.path == path).unwrap().score
        }

        #[test]
        fn other_users_choice_raises_my_search() {
            let repo = team_repo();
            let dp = open_dp(&repo);
            let before = score_of(&dp, "ops/release.md");
            repo.commit_files(
                &[(
                    ".docs-plus/analytics/alice.json",
                    &alice_json("alice", "デプロイ", "ops/release.md"),
                )],
                "alice",
            );
            let after = score_of(&dp, "ops/release.md");
            assert!(after > before, "{after} > {before}");
            assert!(score_of(&dp, "ops/a-other.md") < after);
            let r = search_deploy(&dp);
            let top = &r.hits[0];
            assert_eq!(top.doc.path, "ops/release.md");
            assert_eq!(top.signals.unwrap().query_opens, 1.0);
            assert!(dp.analytics_warnings().is_empty());
        }

        #[test]
        fn broken_member_is_skipped_with_warning_others_still_work() {
            let repo = team_repo();
            repo.commit_files(
                &[
                    (
                        ".docs-plus/analytics/alice.json",
                        &alice_json("alice", "デプロイ", "ops/release.md"),
                    ),
                    (".docs-plus/analytics/bob.json", "{ broken"),
                ],
                "team",
            );
            let dp = open_dp(&repo);
            let s = dp.ranking_signals(crate::state::now_ms());
            assert_eq!(s.reads_30d("ops/release.md"), 1.0);
            let w = dp.analytics_warnings();
            assert_eq!(w.len(), 1, "{w:?}");
            assert!(w[0].contains("bob"));
            let r = search_deploy(&dp);
            assert_eq!(r.hits[0].doc.path, "ops/release.md");
        }

        #[test]
        fn rereads_only_when_origin_tree_changes() {
            let repo = team_repo();
            repo.commit_files(
                &[(
                    ".docs-plus/analytics/alice.json",
                    &alice_json("alice", "デプロイ", "ops/release.md"),
                )],
                "alice",
            );
            let dp = open_dp(&repo);
            let now = crate::state::now_ms();
            let s1 = dp.ranking_signals(now);
            // 文書だけが変わる main の更新では、analytics のツリーは変わらず読み直さない
            repo.push_from_other(&[("documents/ops/c.md", "---\ntitle: C\n---\nx\n")], "doc");
            git(&repo.clone, &["fetch", "-q", "origin"]);
            let s2 = dp.ranking_signals(now);
            assert!(Arc::ptr_eq(&s1, &s2));
            // 別の人の記録が増えれば読み直す
            repo.push_from_other(
                &[(
                    ".docs-plus/analytics/carol.json",
                    &alice_json("carol", "デプロイ", "ops/a-other.md"),
                )],
                "carol",
            );
            git(&repo.clone, &["fetch", "-q", "origin"]);
            let s3 = dp.ranking_signals(now);
            assert!(!Arc::ptr_eq(&s2, &s3));
            assert_eq!(s3.reads_30d("ops/a-other.md"), 1.0);
        }

        #[test]
        fn local_record_does_not_reread_team_when_origin_tree_is_same() {
            let repo = team_repo();
            repo.commit_files(
                &[(
                    ".docs-plus/analytics/alice.json",
                    &alice_json("alice", "デプロイ", "ops/release.md"),
                )],
                "alice",
            );
            let dp = open_dp(&repo);
            let now = crate::state::now_ms();
            assert_eq!(dp.ranking_signals(now).reads_30d("ops/release.md"), 1.0);
            // alice の記録の中身（blob）を消す。全員分を読み直すと読めなくなる。
            let blob = git(
                &repo.clone,
                &["rev-parse", "origin/main:.docs-plus/analytics/alice.json"],
            );
            crate::git::testutil::delete_loose_object(&repo.clone, &blob);
            // 自分の記録だけが増える（origin の analytics のツリーは同じ）→ 全員分は読み直さない
            let ev = vec![Event::Open {
                path: "ops/a-other.md".into(),
            }];
            dp.record_events(Actor::Human, ev, now);
            let s = dp.ranking_signals(now);
            assert_eq!(s.reads_30d("ops/a-other.md"), 1.0);
            assert_eq!(s.reads_30d("ops/release.md"), 1.0);
            assert!(
                dp.analytics_warnings().is_empty(),
                "{:?}",
                dp.analytics_warnings()
            );
        }

        #[test]
        fn broken_own_file_on_main_still_uses_local_and_warns_about_main_only() {
            let repo = team_repo();
            let dp = open_dp(&repo);
            let me = crate::write::user_slug(&dp.cfg.user);
            repo.commit_files(
                &[(&format!(".docs-plus/analytics/{me}.json"), "{ broken")],
                "me",
            );
            let now = crate::state::now_ms();
            let ev = vec![Event::Open {
                path: "ops/release.md".into(),
            }];
            dp.record_events(Actor::Human, ev, now);
            let s = dp.ranking_signals(now);
            // ローカルの分は使う
            assert_eq!(s.reads_30d("ops/release.md"), 1.0);
            // 警告は「main にある分は使わない」（ローカルの分まで使わないとは言わない）
            let w = dp.analytics_warnings();
            assert_eq!(w.len(), 1, "{w:?}");
            assert!(
                w[0].contains(&format!("main にある {me} の記録は使いません")),
                "{w:?}"
            );
        }

        #[test]
        fn my_unpushed_log_counts_at_once_and_is_not_double_counted() {
            let repo = team_repo();
            let dp = open_dp(&repo);
            let me = crate::write::user_slug(&dp.cfg.user);
            // main に自分の記録（AI が a-other を開いた）がある
            let mut l = UserLog::new(&me);
            l.add(
                &today_key(),
                Actor::Ai,
                &Event::Open {
                    path: "ops/a-other.md".into(),
                },
            );
            repo.commit_files(
                &[(&format!(".docs-plus/analytics/{me}.json"), &l.to_json())],
                "me",
            );
            let now = crate::state::now_ms();
            let s = dp.ranking_signals(now);
            assert_eq!(s.reads_30d("ops/a-other.md"), 0.5);
            // 同じ記録がローカルにもある（push 済みの分がローカルに残っている）→ 二重にならない
            let ev = vec![Event::Open {
                path: "ops/a-other.md".into(),
            }];
            dp.record_events(Actor::Ai, ev, now);
            let s = dp.ranking_signals(now);
            assert_eq!(s.reads_30d("ops/a-other.md"), 0.5);
            // まだ push していない分はすぐ効く
            let ev = vec![Event::Open {
                path: "ops/release.md".into(),
            }];
            dp.record_events(Actor::Human, ev, now);
            let s = dp.ranking_signals(now);
            assert_eq!(s.reads_30d("ops/release.md"), 1.0);
            assert_eq!(s.reads_30d("ops/a-other.md"), 0.5);
        }

        #[test]
        fn opt_out_gives_empty_table_and_no_warnings() {
            let repo = team_repo();
            repo.commit_files(
                &[
                    (
                        ".docs-plus/analytics/alice.json",
                        &alice_json("alice", "デプロイ", "ops/release.md"),
                    ),
                    (".docs-plus/analytics/bob.json", "{ broken"),
                ],
                "team",
            );
            let mut dp = open_dp(&repo);
            dp.cfg.analytics = false;
            let s = dp.ranking_signals(crate::state::now_ms());
            assert_eq!(s.reads_30d("ops/release.md"), 0.0);
            assert!(dp.analytics_warnings().is_empty());
        }

        #[test]
        fn own_file_match_is_exact_not_case_insensitive() {
            let repo = team_repo();
            let mut dp = open_dp(&repo);
            dp.cfg.user = "alice".into();
            assert_eq!(crate::write::user_slug(&dp.cfg.user), "alice");
            // main に `Alice.json`（別人）と `alice.json`（自分）。大文字小文字を変えるので
            // 作業ツリーを通さず、一時 index でツリーを作る。
            let git = dp.cfg.git.clone();
            let base = git.resolve_commit("origin/main").unwrap();
            let mut tree = base.clone();
            let tmp = repo._tmp.path().join("idx");
            for (name, user) in [("Alice.json", "Alice"), ("alice.json", "alice")] {
                let mut l = UserLog::new(user);
                if user == "Alice" {
                    l.add(
                        &today_key(),
                        Actor::Human,
                        &Event::Open {
                            path: "ops/release.md".into(),
                        },
                    );
                }
                let blob = git.hash_object(l.to_json().as_bytes(), true).unwrap();
                tree = git
                    .tree_with_file(&tree, &format!(".docs-plus/analytics/{name}"), &blob, &tmp)
                    .unwrap();
            }
            let commit = git
                .commit_tree(&tree, &[base.as_str()], "alice", true)
                .unwrap();
            git.update_ref("refs/remotes/origin/main", &commit, Some(&base), "test")
                .unwrap();
            // 自分のローカルの記録（別人と同じ文書を同じ日に開いた）
            let now = crate::state::now_ms();
            let ev = vec![Event::Open {
                path: "ops/release.md".into(),
            }];
            dp.record_events(Actor::Human, ev, now);
            let s = dp.ranking_signals(now);
            // 別人 1 人日 + 自分 1 人日。`Alice.json` に混ざると 1 人日に潰れる。
            assert_eq!(s.reads_30d("ops/release.md"), 2.0);
            assert!(dp.analytics_warnings().is_empty());
        }

        /// origin の公開ブランチのコミットのツリーのオブジェクトを消し、git が失敗するようにする。
        fn corrupt_origin_ref(repo: &TestRepo) {
            crate::git::testutil::delete_root_tree_object(&repo.clone, "refs/remotes/origin/main");
        }

        #[test]
        fn git_failure_on_tree_is_warned_not_cached_as_empty() {
            let repo = team_repo();
            repo.commit_files(
                &[(
                    ".docs-plus/analytics/alice.json",
                    &alice_json("alice", "デプロイ", "ops/release.md"),
                )],
                "alice",
            );
            let dp = open_dp(&repo);
            let now = crate::state::now_ms();
            let good = dp.ranking_signals(now);
            assert_eq!(good.reads_30d("ops/release.md"), 1.0);
            assert!(dp.analytics_warnings().is_empty());
            corrupt_origin_ref(&repo);
            let bad = dp.ranking_signals(now);
            let w = dp.analytics_warnings();
            assert_eq!(w.len(), 1, "{w:?}");
            assert!(w[0].contains("全員分の記録を読めません"), "{w:?}");
            // 失敗はキャッシュしない（次も試す）
            let again = dp.ranking_signals(now);
            assert!(!Arc::ptr_eq(&bad, &again));
            assert_eq!(dp.analytics_warnings().len(), 1);
        }

        #[test]
        fn unreadable_local_log_is_warned() {
            let repo = repo();
            let dp = open_dp(&repo);
            broken_local(&repo);
            let _ = dp.ranking_signals(NOW);
            let w = dp.analytics_warnings();
            assert_eq!(w.len(), 1, "{w:?}");
            assert!(w[0].contains("ローカルの記録を読めません"), "{w:?}");
        }

        /// ローカルの記録のブランチを、壊れた JSON にする。
        fn broken_local(repo: &TestRepo) {
            let oid = git_stdin(repo, &["hash-object", "-w", "--stdin"], b"{ broken");
            let tree = git_stdin(
                repo,
                &["mktree"],
                format!("100644 blob {oid}\tTest-User.json\n").as_bytes(),
            );
            let commit = git(&repo.clone, &["commit-tree", &tree, "-m", "broken"]);
            git(
                &repo.clone,
                &["update-ref", "refs/heads/docs-plus-analytics", &commit],
            );
        }

        fn git_stdin(repo: &TestRepo, args: &[&str], input: &[u8]) -> String {
            let out = Command::new("git")
                .arg("-C")
                .arg(&repo.clone)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .and_then(|mut c| {
                    c.stdin.take().unwrap().write_all(input)?;
                    c.wait_with_output()
                })
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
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
