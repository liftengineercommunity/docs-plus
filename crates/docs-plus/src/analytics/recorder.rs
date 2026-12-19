//! 記録の入口（`record_events`・`record_get`・`record_zero`）と、ロックを持つ人が保留分を書く関数。
//!
//! 入口は `Err` を返さず `RecordOutcome` にする。失敗は `tracing::warn!`（stderr）に出す。
//! 記録のロックは `RECORD_LOCK_WAIT` だけ待ち、取れなければプロセス内の保留に残す。

use crate::app::{DocsPlus, iso8601};
use crate::docs::{GetParams, GetResult};
use crate::error::{Error, Result};
use crate::write::WriteLock;

use crate::search::{SearchParams, SearchResult};

use super::day::{day_index, day_key};
use super::link::query_key;
use super::log::UserLog;
use super::store::{is_broken_log_error, read_local, write_local};
use super::{Actor, Event, KEEP_DAYS, Pending, RECORD_LOCK_WAIT};

/// 保留分の上限。超えたら古いものから捨てる。
const MAX_PENDING: usize = 1000;

/// 保留分が上限を超えていたら、古いものから捨てる。
fn cap_pending(pending: &mut Vec<Pending>) {
    if pending.len() > MAX_PENDING {
        let over = pending.len() - MAX_PENDING;
        pending.drain(..over);
        tracing::warn!("記録の保留が多すぎるため、古い {over} 件を捨てました");
    }
}

/// 記録の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordOutcome {
    /// `[user] analytics = false`。何も作らない。
    Disabled,
    /// 書く必要が無かった（すでに入っている、または記録する行動が無い）。
    Unchanged,
    /// ローカルの orphan ブランチを進めた。値は新しい先頭。
    Written(String),
    /// ロックが取れず、プロセス内の保留に残した。
    Deferred,
    /// 失敗した（理由つき）。
    Failed(String),
}

impl DocsPlus {
    /// 行動を記録する。`now_ms` は UTC ミリ秒（日の区切りは UTC）。
    pub fn record_events(&self, actor: Actor, events: Vec<Event>, now_ms: i64) -> RecordOutcome {
        if !self.cfg.analytics {
            return RecordOutcome::Disabled;
        }
        let day = day_key(day_index(now_ms));
        match self.analytics().pending.lock() {
            Ok(mut pending) => {
                pending.extend(events.into_iter().map(|event| Pending {
                    day: day.clone(),
                    actor,
                    event,
                }));
                cap_pending(&mut pending);
            }
            Err(_) => return fail("記録の保留のロックが壊れています".to_string()),
        }
        let dir = match self.cfg.state_dir() {
            Ok(d) => d,
            Err(e) => return fail(e.to_string()),
        };
        match WriteLock::acquire_within(&dir, RECORD_LOCK_WAIT) {
            Ok(Some(lock)) => match self.write_pending_locked(&lock, now_ms) {
                Ok(outcome) => outcome,
                Err(e) => fail(e.to_string()),
            },
            Ok(None) => {
                tracing::debug!("記録のロックが取れないため、保留に残しました");
                RecordOutcome::Deferred
            }
            Err(e) => fail(e.to_string()),
        }
    }

    /// 保留分があれば、ロックを `wait` まで待って書く（CLI の終わりや MCP の終了時用）。
    /// 保留分が無ければ `Unchanged`。ロックが取れなければ `Deferred`（保留は残る）。
    pub fn flush_pending(&self, wait: std::time::Duration, now_ms: i64) -> RecordOutcome {
        match self.analytics().pending.lock() {
            Ok(p) if p.is_empty() => return RecordOutcome::Unchanged,
            Ok(_) => {}
            Err(_) => return fail("記録の保留のロックが壊れています".to_string()),
        }
        let dir = match self.cfg.state_dir() {
            Ok(d) => d,
            Err(e) => return fail(e.to_string()),
        };
        match WriteLock::acquire_within(&dir, wait) {
            Ok(Some(lock)) => match self.write_pending_locked(&lock, now_ms) {
                Ok(outcome) => outcome,
                Err(e) => fail(e.to_string()),
            },
            Ok(None) => RecordOutcome::Deferred,
            Err(e) => fail(e.to_string()),
        }
    }

    /// 記録が保留（`Deferred`）になったとき、CLI が終わる前に書き切る。まず別スレッドの push の終わりを待つ
    /// （lazy fetch が始めた push は記録のロックを持ち、ロックの待ち時間より長引くことがある）。
    /// そのうえでロックを `wait` まで待って書く。それでも書けなければ `Deferred` を返す（保留は残る）。
    /// `Deferred` 以外はそのまま返す。
    pub fn settle_record(
        &self,
        outcome: RecordOutcome,
        wait: std::time::Duration,
        now_ms: i64,
    ) -> RecordOutcome {
        if outcome != RecordOutcome::Deferred {
            return outcome;
        }
        self.wait_background_push();
        self.flush_pending(wait, now_ms)
    }

    /// get の結果から、本文を返した文書（索引にあるものだけ）を Open として記録する。
    /// `ref` つきの get でも、索引（ローカル公開ブランチ）にあるパスなら数える。
    pub fn record_get(
        &self,
        actor: Actor,
        _p: &GetParams,
        r: &GetResult,
        now_ms: i64,
    ) -> RecordOutcome {
        if !self.cfg.analytics {
            return RecordOutcome::Disabled;
        }
        // docs は本文を返したものだけ（unchanged・not_fetched・missing は別の一覧）。
        let paths: Vec<&str> = match self.index() {
            Ok(idx) => r
                .docs
                .iter()
                .map(|d| d.summary.path.as_str())
                .filter(|path| idx.get(path).is_some())
                .collect(),
            Err(e) => return fail(e.to_string()),
        };
        let mut events: Vec<Event> = paths
            .iter()
            .map(|path| Event::Open {
                path: path.to_string(),
            })
            .collect();
        // AI が直前の検索の結果から開いたものは、検索語とも結びつける（人間の get は結びつけない）。
        if actor == Actor::Ai {
            match self.analytics().last_search.lock() {
                Ok(slot) => {
                    if let Some(last) = slot.as_ref() {
                        events.extend(paths.iter().filter_map(|path| {
                            last.link(path, now_ms).map(|q| Event::SearchOpen {
                                query: q.to_string(),
                                path: path.to_string(),
                            })
                        }));
                    }
                }
                Err(_) => tracing::warn!("直前の検索のロックが壊れています"),
            }
        }
        if events.is_empty() {
            return RecordOutcome::Unchanged;
        }
        self.record_events(actor, events, now_ms)
    }

    /// 検索が 0 件だったとき、その検索語を `zero` に記録する（保存してよい語だけ。`query_key`）。
    /// タグ・フォルダ・ラベルで絞った検索と、ページ送りの先が空なだけの検索は、語そのものの
    /// 文書が無いとは言えないので記録しない。
    pub fn record_zero(
        &self,
        actor: Actor,
        p: &SearchParams,
        r: &SearchResult,
        now_ms: i64,
    ) -> RecordOutcome {
        if !self.cfg.analytics {
            return RecordOutcome::Disabled;
        }
        let narrowed =
            !p.filters.tags.is_empty() || p.filters.folder.is_some() || !r.labels.is_empty();
        if !r.hits.is_empty() || r.offset > 0 || narrowed {
            return RecordOutcome::Unchanged;
        }
        // 保存した語は、一覧にするときに `query_key` をもう一度かけて同じ形になるものだけを使う。
        // 保存の側で同じ条件にしないと、書いたのに一覧に出ない語ができる。
        match query_key(&p.query).filter(|k| query_key(k).as_deref() == Some(k.as_str())) {
            Some(query) => self.record_events(actor, vec![Event::Zero { query }], now_ms),
            None => RecordOutcome::Unchanged,
        }
    }

    /// 保留分を全部ローカルの記録に書く。呼び出し側が `WriteLock` を持っていること。
    /// 保留分は書けてから消す。一時的な失敗なら保留に戻す（上限あり）。
    /// ローカルの記録が壊れている（作り直すまで読めない）ときだけ、戻さずに捨てる
    /// （戻すと増え続けるため）。
    pub(crate) fn write_pending_locked(
        &self,
        _lock: &WriteLock,
        now_ms: i64,
    ) -> Result<RecordOutcome> {
        let pending: Vec<Pending> = {
            let mut guard = self
                .analytics()
                .pending
                .lock()
                .map_err(|_| Error::internal("記録の保留のロックが壊れています"))?;
            std::mem::take(&mut *guard)
        };
        if pending.is_empty() {
            return Ok(RecordOutcome::Unchanged);
        }
        let result = self.write_pending_batch(&pending, now_ms);
        if let Err(e) = &result
            && !is_broken_log_error(e)
            && let Ok(mut guard) = self.analytics().pending.lock()
        {
            // 取り出している間に増えた分は後ろに回す。
            let newer = std::mem::take(&mut *guard);
            *guard = pending;
            guard.extend(newer);
            cap_pending(&mut guard);
        }
        result
    }

    fn write_pending_batch(&self, pending: &[Pending], now_ms: i64) -> Result<RecordOutcome> {
        let git = &self.cfg.git;
        let local = read_local(git, &self.cfg.user)?;
        let mut log = local.log;
        let mut changed = false;
        for p in pending {
            changed |= log.add(&p.day, p.actor, &p.event);
        }
        if !changed {
            return Ok(RecordOutcome::Unchanged);
        }
        log.prune(day_index(now_ms), KEEP_DAYS);
        stamp(&mut log, &self.cfg.user, now_ms);
        let message = format!("analytics: {} 件の記録を追加", pending.len());
        let tip = write_local(git, &self.cfg.user, local.tip.as_deref(), &log, &message)?;
        Ok(RecordOutcome::Written(tip))
    }
}

fn stamp(log: &mut UserLog, user: &str, now_ms: i64) {
    log.user = crate::write::user_slug(user);
    log.updated_at = Some(iso8601(now_ms));
}

fn fail(msg: String) -> RecordOutcome {
    tracing::warn!("検索の行動の記録に失敗しました: {msg}");
    RecordOutcome::Failed(msg)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::config::Overrides;
    use crate::git::testutil::{TestRepo, git};

    const NOW: i64 = 1_796_990_400_000; // 2026-12-11T12:00:00Z

    fn doc(title: &str) -> String {
        format!("---\ntitle: {title}\ntags: [ops]\nsummary: 要約\n---\n本文\n")
    }

    fn repo() -> TestRepo {
        let repo = TestRepo::new();
        repo.commit_files(
            &[
                ("documents/ops/release.md", &doc("リリース")),
                ("documents/ops/oncall.md", &doc("当番")),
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

    fn get(dp: &DocsPlus, paths: &[&str], git_ref: Option<&str>) -> (GetParams, GetResult) {
        let p = GetParams {
            paths: paths.iter().map(|s| s.to_string()).collect(),
            git_ref: git_ref.map(str::to_string),
            ..Default::default()
        };
        let (r, _) = dp.get(&p).unwrap();
        // lazy fetch が別スレッドで始めた記録の push が、この後の記録のロックの待ちと重ならないように
        dp.wait_background_push();
        (p, r)
    }

    fn tip(repo: &TestRepo) -> Option<String> {
        Command::new("git")
            .arg("-C")
            .arg(&repo.clone)
            .args([
                "rev-parse",
                "--verify",
                "-q",
                "refs/heads/docs-plus-analytics",
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    }

    fn log_json(repo: &TestRepo) -> String {
        git(&repo.clone, &["show", "docs-plus-analytics:Test-User.json"])
    }

    #[test]
    fn written_then_unchanged_keeps_tip() {
        let repo = repo();
        let dp = open(&repo);
        let (p, r) = get(&dp, &["ops/release.md"], None);
        let RecordOutcome::Written(t1) = dp.record_get(Actor::Ai, &p, &r, NOW) else {
            panic!("Written になるはず");
        };
        assert_eq!(tip(&repo), Some(t1.clone()));
        let json = log_json(&repo);
        assert!(
            json.contains("2026-12-11") && json.contains("ops/release.md"),
            "{json}"
        );
        assert_eq!(
            dp.record_get(Actor::Ai, &p, &r, NOW + 1000),
            RecordOutcome::Unchanged
        );
        assert_eq!(tip(&repo), Some(t1));
    }

    #[test]
    fn skips_unchanged_missing_and_not_in_index_but_counts_ref_in_index() {
        let repo = repo();
        // 索引（main）に無い文書を別ブランチに作る。作業ツリーは戻す。
        git(&repo.clone, &["checkout", "-q", "-b", "other"]);
        std::fs::write(repo.clone.join("documents/ops/new.md"), doc("新規")).unwrap();
        git(&repo.clone, &["add", "-A"]);
        git(&repo.clone, &["commit", "-q", "-m", "new"]);
        git(&repo.clone, &["checkout", "-q", "main"]);
        let dp = open(&repo);

        // ref つきでも、索引にあるパスは数え、索引に無いパスは数えない。
        let (p, r) = get(&dp, &["ops/new.md", "ops/oncall.md"], Some("other"));
        assert_eq!(r.docs.len(), 2);
        assert!(matches!(
            dp.record_get(Actor::Human, &p, &r, NOW),
            RecordOutcome::Written(_)
        ));
        let json = log_json(&repo);
        assert!(json.contains("ops/oncall.md"), "{json}");
        assert!(!json.contains("ops/new.md"), "{json}");

        // unchanged・missing は数えない（記録するものが無いので先頭も動かない）。
        let (_, first) = get(&dp, &["ops/release.md"], None);
        let blob = first.docs[0].blob.clone();
        let p = GetParams {
            paths: vec!["ops/release.md".into(), "ops/nothing.md".into()],
            if_not_changed_since: HashMap::from([("ops/release.md".to_string(), blob)]),
            ..Default::default()
        };
        let (r, _) = dp.get(&p).unwrap();
        dp.wait_background_push();
        assert!(r.docs.is_empty() && r.unchanged.len() == 1 && r.missing.len() == 1);
        let before = tip(&repo);
        assert_eq!(
            dp.record_get(Actor::Ai, &p, &r, NOW),
            RecordOutcome::Unchanged
        );
        assert_eq!(tip(&repo), before);

        // not_fetched は docs に入らない。
        let mut r2 = first.clone();
        r2.not_fetched = vec!["ops/release.md".into()];
        r2.docs.clear();
        assert_eq!(
            dp.record_get(Actor::Ai, &p, &r2, NOW),
            RecordOutcome::Unchanged
        );
        assert_eq!(tip(&repo), before);
    }

    #[test]
    fn deferred_while_locked_then_pending_is_written() {
        let repo = repo();
        let dp = open(&repo);
        let dir = dp.cfg.state_dir().unwrap();
        let held = WriteLock::acquire(&dir).unwrap();
        let (p, r) = get(&dp, &["ops/release.md"], None);
        let start = Instant::now();
        assert_eq!(
            dp.record_get(Actor::Ai, &p, &r, NOW),
            RecordOutcome::Deferred
        );
        // Why: `record_get` はロックを `RECORD_LOCK_WAIT` まで待ってから保留に残すので、「すぐ返る」ことは
        // 確かめない。下限はロックを実際に取りに行ったことの確認。上限は待ち時間の 10 倍で、CPU 負荷の
        // 揺れでは届かず、ロックを待ち続ける実装なら超える
        let elapsed = start.elapsed();
        assert!(
            elapsed >= RECORD_LOCK_WAIT,
            "ロックを取りに行かずに返った: {elapsed:?}"
        );
        assert!(
            elapsed < RECORD_LOCK_WAIT * 10,
            "ロックを待ち続けている: {elapsed:?}"
        );
        assert_eq!(tip(&repo), None);
        drop(held);

        let (p2, r2) = get(&dp, &["ops/oncall.md"], None);
        assert!(matches!(
            dp.record_get(Actor::Ai, &p2, &r2, NOW),
            RecordOutcome::Written(_)
        ));
        let json = log_json(&repo);
        assert!(
            json.contains("ops/release.md") && json.contains("ops/oncall.md"),
            "{json}"
        );
    }

    #[test]
    fn opt_out_is_disabled_and_makes_no_ref() {
        let repo = repo();
        std::fs::create_dir_all(repo.clone.join(".docs-plus")).unwrap();
        std::fs::write(
            repo.clone.join(crate::config::LOCAL_CONFIG_FILE),
            "[user]\nanalytics = false\n",
        )
        .unwrap();
        let dp = open(&repo);
        assert!(!dp.cfg.analytics);
        let (p, r) = get(&dp, &["ops/release.md"], None);
        assert_eq!(
            dp.record_get(Actor::Ai, &p, &r, NOW),
            RecordOutcome::Disabled
        );
        let ev = vec![Event::Open {
            path: "ops/release.md".into(),
        }];
        assert_eq!(
            dp.record_events(Actor::Human, ev, NOW),
            RecordOutcome::Disabled
        );
        assert_eq!(tip(&repo), None);
    }

    #[test]
    fn broken_local_json_is_failed_not_err() {
        let repo = repo();
        let dp = open(&repo);
        let out = Command::new("git")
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
        let oid = String::from_utf8_lossy(&out.stdout).trim().to_string();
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

        let (p, r) = get(&dp, &["ops/release.md"], None);
        match dp.record_get(Actor::Ai, &p, &r, NOW) {
            RecordOutcome::Failed(msg) => assert!(msg.contains("git branch -D"), "{msg}"),
            other => panic!("Failed になるはず: {other:?}"),
        }
        assert_eq!(tip(&repo), Some(commit));
    }

    #[test]
    fn flush_pending_writes_deferred_and_is_unchanged_when_empty() {
        let repo = repo();
        let dp = open(&repo);
        assert_eq!(
            dp.flush_pending(Duration::from_millis(10), NOW),
            RecordOutcome::Unchanged
        );
        let dir = dp.cfg.state_dir().unwrap();
        let held = WriteLock::acquire(&dir).unwrap();
        let (p, r) = get(&dp, &["ops/release.md"], None);
        assert_eq!(
            dp.record_get(Actor::Human, &p, &r, NOW),
            RecordOutcome::Deferred
        );
        // ロックが続く間は Deferred のまま、保留は残る。
        assert_eq!(
            dp.flush_pending(Duration::from_millis(50), NOW),
            RecordOutcome::Deferred
        );
        assert_eq!(dp.analytics().pending.lock().unwrap().len(), 1);
        drop(held);
        assert!(matches!(
            dp.flush_pending(Duration::from_secs(1), NOW),
            RecordOutcome::Written(_)
        ));
        assert!(log_json(&repo).contains("ops/release.md"));
        assert!(dp.analytics().pending.lock().unwrap().is_empty());
    }

    #[test]
    fn settle_record_returns_other_outcomes_untouched_and_stays_deferred_while_locked() {
        let repo = repo();
        let dp = open(&repo);
        assert_eq!(
            dp.settle_record(RecordOutcome::Unchanged, Duration::from_millis(10), NOW),
            RecordOutcome::Unchanged
        );
        let held = WriteLock::acquire(&dp.cfg.state_dir().unwrap()).unwrap();
        let (p, r) = get(&dp, &["ops/release.md"], None);
        let deferred = dp.record_get(Actor::Human, &p, &r, NOW);
        assert_eq!(deferred, RecordOutcome::Deferred);
        assert_eq!(
            dp.settle_record(deferred, Duration::from_millis(50), NOW),
            RecordOutcome::Deferred
        );
        assert_eq!(dp.analytics().pending.lock().unwrap().len(), 1);
        drop(held);
    }

    #[test]
    fn transient_failure_keeps_pending_and_caps_it() {
        let repo = repo();
        let dp = open(&repo);
        let git = &dp.cfg.git;
        let c1 = write_local(
            git,
            &dp.cfg.user,
            None,
            &UserLog::new(&crate::write::user_slug(&dp.cfg.user)),
            "init",
        )
        .unwrap();
        crate::analytics::store::tests::break_tree(&repo, &c1);
        let (p, r) = get(&dp, &["ops/release.md"], None);
        assert!(matches!(
            dp.record_get(Actor::Ai, &p, &r, NOW),
            RecordOutcome::Failed(_)
        ));
        assert_eq!(dp.analytics().pending.lock().unwrap().len(), 1, "戻す");
        assert_eq!(tip(&repo), Some(c1));

        let many: Vec<Event> = (0..1005)
            .map(|i| Event::Open {
                path: format!("ops/{i}.md"),
            })
            .collect();
        assert!(matches!(
            dp.record_events(Actor::Ai, many, NOW),
            RecordOutcome::Failed(_)
        ));
        let pending = dp.analytics().pending.lock().unwrap();
        assert_eq!(pending.len(), MAX_PENDING);
        // 古いものから捨てる（最後は新しいもの）。
        assert!(matches!(
            &pending.last().unwrap().event,
            Event::Open { path } if path == "ops/1004.md"
        ));
    }

    #[test]
    fn broken_json_discards_pending() {
        let repo = repo();
        let dp = open(&repo);
        let git = &dp.cfg.git;
        let blob = git.hash_object(b"{ broken", true).unwrap();
        let file = crate::analytics::store::user_file(&dp.cfg.user);
        let tree = git.mktree_blobs(&[(file.as_str(), blob.as_str())]).unwrap();
        let c = git.commit_tree(&tree, &[], "broken", true).unwrap();
        git.update_ref(crate::analytics::LOCAL_REF, &c, None, "test")
            .unwrap();
        let (p, r) = get(&dp, &["ops/release.md"], None);
        assert!(matches!(
            dp.record_get(Actor::Ai, &p, &r, NOW),
            RecordOutcome::Failed(_)
        ));
        assert!(dp.analytics().pending.lock().unwrap().is_empty(), "捨てる");
    }

    fn mcp_get(dp: &DocsPlus, v: serde_json::Value) -> serde_json::Value {
        let args = v.as_object().unwrap().clone();
        crate::mcp::call(dp, "get", &args).unwrap()
    }

    fn today_ai_open(repo: &TestRepo) -> Vec<String> {
        let v: serde_json::Value = serde_json::from_str(&log_json(repo)).unwrap();
        let today = day_key(day_index(crate::state::now_ms()));
        v["days"][today.as_str()]["ai"]["open"]
            .as_array()
            .map(|a| a.iter().map(|s| s.as_str().unwrap().to_string()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn mcp_get_records_open_without_touching_checkout() {
        let repo = repo();
        let dp = open(&repo);
        let branch_before = git(&repo.clone, &["rev-parse", "--abbrev-ref", "HEAD"]);
        let head_before = git(&repo.clone, &["rev-parse", "HEAD"]);
        mcp_get(&dp, serde_json::json!({ "paths": ["ops/release.md"] }));
        assert_eq!(today_ai_open(&repo), vec!["ops/release.md".to_string()]);
        assert_eq!(
            git(&repo.clone, &["rev-parse", "--abbrev-ref", "HEAD"]),
            branch_before
        );
        assert_eq!(git(&repo.clone, &["rev-parse", "HEAD"]), head_before);
        assert!(
            git(&repo.clone, &["status", "--porcelain"])
                .trim()
                .is_empty()
        );
    }

    #[test]
    fn mcp_get_again_keeps_one_entry_and_tip() {
        let repo = repo();
        let dp = open(&repo);
        let first = mcp_get(&dp, serde_json::json!({ "paths": ["ops/release.md"] }));
        let t1 = tip(&repo);
        assert!(t1.is_some());
        let blob = first["result"]["docs"][0]["blob"].as_str().unwrap();
        mcp_get(
            &dp,
            serde_json::json!({ "paths": ["ops/release.md"], "force": true }),
        );
        mcp_get(
            &dp,
            serde_json::json!({
                "paths": ["ops/release.md"],
                "if_not_changed_since": { "ops/release.md": blob }
            }),
        );
        assert_eq!(today_ai_open(&repo), vec!["ops/release.md".to_string()]);
        assert_eq!(tip(&repo), t1);
    }

    #[test]
    fn broken_record_does_not_change_get_result() {
        let repo = repo();
        let dp = open(&repo);
        let args = serde_json::json!({ "paths": ["ops/oncall.md"] });
        // 記録の無い状態で同じ get を先に取っておく（記録は ops/release.md だけ）。
        let clean = mcp_get(&dp, args.clone());
        // 記録のブランチを、JSON でない木に差し替えて壊す。
        let bad = {
            let out = Command::new("git")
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
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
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
                    .write_all(format!("100644 blob {bad}\tTest-User.json\n").as_bytes())?;
                c.wait_with_output()
            })
            .unwrap();
        let tree = String::from_utf8_lossy(&mk.stdout).trim().to_string();
        let commit = git(&repo.clone, &["commit-tree", &tree, "-m", "broken"]);
        git(
            &repo.clone,
            &["update-ref", "refs/heads/docs-plus-analytics", &commit],
        );
        let after = mcp_get(&dp, args);
        assert_eq!(after["result"], clean["result"]);
        assert_eq!(tip(&repo), Some(commit));
    }

    fn spec_repo() -> TestRepo {
        let repo = TestRepo::new();
        repo.commit_files(
            &[
                (
                    "documents/spec/payment-errors.md",
                    "---\ntitle: 決済エラー\ntags: [ops]\nsummary: 要約\n---\n決済 エラー の対処\n",
                ),
                ("documents/ops/oncall.md", &doc("当番")),
            ],
            "docs",
        );
        repo
    }

    fn search(dp: &DocsPlus, q: &str, now_ms: i64) -> crate::search::SearchResult {
        search_with(
            dp,
            crate::search::SearchParams {
                query: q.into(),
                ..Default::default()
            },
            now_ms,
        )
    }

    fn search_with(
        dp: &DocsPlus,
        p: crate::search::SearchParams,
        now_ms: i64,
    ) -> crate::search::SearchResult {
        let (r, _) = dp.search(&p).unwrap();
        dp.wait_background_push();
        dp.remember_search(&p, &r, now_ms);
        r
    }

    fn day_json(repo: &TestRepo, actor: &str) -> serde_json::Value {
        let v: serde_json::Value = serde_json::from_str(&log_json(repo)).unwrap();
        let day = day_key(day_index(NOW));
        v["days"][day.as_str()][actor].clone()
    }

    #[test]
    fn ai_get_within_window_records_search_open_and_open() {
        let repo = spec_repo();
        let dp = open(&repo);
        let r = search(&dp, "決済 エラー", NOW);
        assert_eq!(r.hits[0].doc.path, "spec/payment-errors.md");
        let (p, g) = get(&dp, &["spec/payment-errors.md"], None);
        assert!(matches!(
            dp.record_get(Actor::Ai, &p, &g, NOW + 3 * 60_000),
            RecordOutcome::Written(_)
        ));
        let ai = day_json(&repo, "ai");
        assert_eq!(
            ai["search_open"]["エラー 決済"],
            serde_json::json!(["spec/payment-errors.md"])
        );
        assert_eq!(ai["open"], serde_json::json!(["spec/payment-errors.md"]));
    }

    #[test]
    fn late_or_outside_results_are_only_open() {
        let repo = spec_repo();
        let dp = open(&repo);
        search(&dp, "決済 エラー", NOW);
        // 11 分後。
        let (p, g) = get(&dp, &["spec/payment-errors.md"], None);
        dp.record_get(Actor::Ai, &p, &g, NOW + 11 * 60_000);
        // 結果に無い文書。
        let (p2, g2) = get(&dp, &["ops/oncall.md"], None);
        dp.record_get(Actor::Ai, &p2, &g2, NOW + 60_000);
        let ai = day_json(&repo, "ai");
        assert_eq!(ai["search_open"], serde_json::json!({}));
        assert_eq!(
            ai["open"],
            serde_json::json!(["ops/oncall.md", "spec/payment-errors.md"])
        );
    }

    #[test]
    fn token_query_leaves_no_trace() {
        let repo = spec_repo();
        let dp = open(&repo);
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let q = format!("決済 エラー {token}");
        search(&dp, &q, NOW);
        let (p, g) = get(&dp, &["spec/payment-errors.md"], None);
        dp.record_get(Actor::Ai, &p, &g, NOW + 60_000);
        let json = log_json(&repo);
        assert_eq!(
            day_json(&repo, "ai")["open"],
            serde_json::json!(["spec/payment-errors.md"])
        );
        assert!(
            !json.contains(&token) && !json.contains(&token.to_lowercase()),
            "{json}"
        );
        assert!(!json.contains("エラー 決済"), "{json}");
        assert_eq!(day_json(&repo, "ai")["search_open"], serde_json::json!({}));
    }

    #[test]
    fn human_get_is_not_linked() {
        let repo = spec_repo();
        let dp = open(&repo);
        search(&dp, "決済 エラー", NOW);
        let (p, g) = get(&dp, &["spec/payment-errors.md"], None);
        dp.record_get(Actor::Human, &p, &g, NOW + 60_000);
        let human = day_json(&repo, "human");
        assert_eq!(human["search_open"], serde_json::json!({}));
        assert_eq!(human["open"], serde_json::json!(["spec/payment-errors.md"]));
    }

    #[test]
    fn each_search_replaces_the_last_and_opt_out_remembers_nothing() {
        let repo = spec_repo();
        let dp = open(&repo);
        search(&dp, "決済 エラー", NOW);
        search(&dp, "当番", NOW + 1000);
        let (p, g) = get(&dp, &["spec/payment-errors.md"], None);
        dp.record_get(Actor::Ai, &p, &g, NOW + 2000);
        assert_eq!(day_json(&repo, "ai")["search_open"], serde_json::json!({}));
        let (p2, g2) = get(&dp, &["ops/oncall.md"], None);
        dp.record_get(Actor::Ai, &p2, &g2, NOW + 3000);
        assert_eq!(
            day_json(&repo, "ai")["search_open"],
            serde_json::json!({ "当番": ["ops/oncall.md"] })
        );

        let repo = spec_repo();
        std::fs::create_dir_all(repo.clone.join(".docs-plus")).unwrap();
        std::fs::write(
            repo.clone.join(crate::config::LOCAL_CONFIG_FILE),
            "[user]\nanalytics = false\n",
        )
        .unwrap();
        let dp = open(&repo);
        search(&dp, "決済 エラー", NOW);
        assert!(dp.analytics().last_search.lock().unwrap().is_none());
    }

    #[test]
    fn mcp_search_then_get_links() {
        let repo = spec_repo();
        let dp = open(&repo);
        let args = |v: serde_json::Value| v.as_object().unwrap().clone();
        let s = crate::mcp::call(
            &dp,
            "search",
            &args(serde_json::json!({ "query": "決済 エラー" })),
        )
        .unwrap();
        // search の応答に記録の痕跡は出ない。
        assert!(!s.to_string().contains("search_open"));
        mcp_get(
            &dp,
            serde_json::json!({ "paths": ["spec/payment-errors.md"] }),
        );
        // 実時刻で動くので、どの日のキーでも探す。
        let v: serde_json::Value = serde_json::from_str(&log_json(&repo)).unwrap();
        let found = v["days"].as_object().unwrap().values().any(|d| {
            d["ai"]["search_open"]["エラー 決済"] == serde_json::json!(["spec/payment-errors.md"])
                && d["ai"]["open"] == serde_json::json!(["spec/payment-errors.md"])
        });
        assert!(found, "{v}");
    }

    #[test]
    fn paging_keeps_earlier_pages() {
        let repo = spec_repo();
        let dp = open(&repo);
        let page = |offset: Option<usize>| crate::search::SearchParams {
            query: "要約".into(),
            filters: crate::search::Filters {
                limit: Some(1),
                offset,
                ..Default::default()
            },
            ..Default::default()
        };
        let first = search_with(&dp, page(None), NOW);
        let second = search_with(&dp, page(Some(1)), NOW + 1000);
        assert_eq!(first.hits.len(), 1);
        assert_eq!(second.hits.len(), 1);
        let p1 = first.hits[0].doc.path.clone();
        let p2 = second.hits[0].doc.path.clone();
        assert_ne!(p1, p2);
        // 1 ページ目にあった文書も、2 ページ目の文書も結びつく
        let (p, g) = get(&dp, &[p1.as_str(), p2.as_str()], None);
        dp.record_get(Actor::Ai, &p, &g, NOW + 2000);
        let mut want = vec![p1, p2];
        want.sort();
        assert_eq!(
            day_json(&repo, "ai")["search_open"],
            serde_json::json!({ "要約": want })
        );
    }

    #[test]
    fn paging_does_not_extend_earlier_pages() {
        let repo = spec_repo();
        let dp = open(&repo);
        let page = |offset: Option<usize>| crate::search::SearchParams {
            query: "要約".into(),
            filters: crate::search::Filters {
                limit: Some(1),
                offset,
                ..Default::default()
            },
            ..Default::default()
        };
        let min = 60_000;
        let first = search_with(&dp, page(None), NOW);
        let second = search_with(&dp, page(Some(1)), NOW + 25 * min);
        let p1 = first.hits[0].doc.path.clone();
        let p2 = second.hits[0].doc.path.clone();
        // 30 分前の 1 ページ目の文書は結びつかず、5 分前の 2 ページ目の文書だけ結びつく
        let (p, g) = get(&dp, &[p1.as_str(), p2.as_str()], None);
        dp.record_get(Actor::Ai, &p, &g, NOW + 30 * min);
        assert_eq!(
            day_json(&repo, "ai")["search_open"],
            serde_json::json!({ "要約": [p2] })
        );
    }

    #[test]
    fn offset_with_other_conditions_replaces() {
        let repo = spec_repo();
        let dp = open(&repo);
        search(&dp, "決済 エラー", NOW);
        // 別の検索語で offset つき: ページ送りの続きではないので置き換える
        search_with(
            &dp,
            crate::search::SearchParams {
                query: "当番".into(),
                filters: crate::search::Filters {
                    offset: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            },
            NOW + 1000,
        );
        let (p, g) = get(&dp, &["spec/payment-errors.md"], None);
        dp.record_get(Actor::Ai, &p, &g, NOW + 2000);
        assert_eq!(day_json(&repo, "ai")["search_open"], serde_json::json!({}));
    }

    fn zero_search(
        dp: &DocsPlus,
        actor: Actor,
        p: crate::search::SearchParams,
        now_ms: i64,
    ) -> RecordOutcome {
        let r = search_with(dp, p.clone(), now_ms);
        dp.record_zero(actor, &p, &r, now_ms)
    }

    fn query(q: &str) -> crate::search::SearchParams {
        crate::search::SearchParams {
            query: q.into(),
            ..Default::default()
        }
    }

    #[test]
    fn zero_hit_search_records_the_normalized_query_for_each_actor() {
        let repo = spec_repo();
        let dp = open(&repo);
        assert!(matches!(
            zero_search(&dp, Actor::Human, query("展開 カナリア"), NOW),
            RecordOutcome::Written(_)
        ));
        assert!(matches!(
            zero_search(&dp, Actor::Ai, query("存在しない"), NOW + 1000),
            RecordOutcome::Written(_)
        ));
        assert_eq!(
            day_json(&repo, "human")["zero"],
            serde_json::json!(["カナリア 展開"])
        );
        assert_eq!(
            day_json(&repo, "ai")["zero"],
            serde_json::json!(["存在しない"])
        );
        // 同じ語を語順・空白を変えて探し直しても、同じ日に 1 つのまま（書くものが無い）
        assert_eq!(
            zero_search(&dp, Actor::Human, query("カナリア　展開"), NOW + 2000),
            RecordOutcome::Unchanged
        );
    }

    #[test]
    fn searches_that_are_not_gaps_or_not_savable_record_nothing() {
        let repo = spec_repo();
        let dp = open(&repo);
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let with = |f: crate::search::Filters| crate::search::SearchParams {
            query: "カナリア".into(),
            filters: f,
            ..Default::default()
        };
        let cases = [
            // 当たる検索
            query("決済 エラー"),
            // 絞り込みのせいで 0 件になりうる検索
            with(crate::search::Filters {
                tags: vec!["ops".into()],
                ..Default::default()
            }),
            with(crate::search::Filters {
                folder: Some("ops".into()),
                ..Default::default()
            }),
            query("[ops] カナリア"),
            // ページ送りの先が空なだけの検索
            with(crate::search::Filters {
                offset: Some(5),
                ..Default::default()
            }),
            // 保存できない語
            query(&token),
            query(&format!("カナリア {token}")),
            query("[ops]"),
            query("   "),
            query(&"あ".repeat(65)),
        ];
        for p in cases {
            assert_eq!(
                zero_search(&dp, Actor::Ai, p.clone(), NOW),
                RecordOutcome::Unchanged,
                "{p:?}"
            );
        }
        assert_eq!(tip(&repo), None);
    }

    #[test]
    fn zero_hit_search_saves_only_words_that_key_to_themselves() {
        // 保存した語を読むとき（一覧）は、その語がもう一度同じ形になるものだけを使う。保存の側も同じ条件にして、
        // 保存したものが一覧に出ないことがないようにする
        let repo = spec_repo();
        let dp = open(&repo);
        // 「b] [a」は「[a b]」に、「İ」64 個は小文字にすると 128 文字になり、保存しても読み直せない形になる
        for q in ["b] [a".to_string(), "İ".repeat(64)] {
            assert_eq!(
                zero_search(&dp, Actor::Human, query(&q), NOW),
                RecordOutcome::Unchanged,
                "{q}"
            );
        }
        assert_eq!(tip(&repo), None);
        assert!(matches!(
            zero_search(&dp, Actor::Human, query("展開 カナリア"), NOW),
            RecordOutcome::Written(_)
        ));
        let saved = day_json(&repo, "human")["zero"].clone();
        let saved: Vec<&str> = saved
            .as_array()
            .unwrap()
            .iter()
            .map(|q| q.as_str().unwrap())
            .collect();
        assert_eq!(saved, ["カナリア 展開"]);
        for q in saved {
            assert_eq!(query_key(q).as_deref(), Some(q));
        }
    }

    #[test]
    fn zero_hit_search_is_not_recorded_on_opt_out() {
        let repo = spec_repo();
        std::fs::create_dir_all(repo.clone.join(".docs-plus")).unwrap();
        std::fs::write(
            repo.clone.join(crate::config::LOCAL_CONFIG_FILE),
            "[user]\nanalytics = false\n",
        )
        .unwrap();
        let dp = open(&repo);
        assert_eq!(
            zero_search(&dp, Actor::Human, query("カナリア"), NOW),
            RecordOutcome::Disabled
        );
        assert_eq!(tip(&repo), None);
    }

    #[test]
    fn failed_mcp_search_forgets_the_last_search() {
        let repo = spec_repo();
        let dp = open(&repo);
        let args = |v: serde_json::Value| v.as_object().unwrap().clone();
        crate::mcp::call(
            &dp,
            "search",
            &args(serde_json::json!({ "query": "決済 エラー" })),
        )
        .unwrap();
        assert!(dp.analytics().last_search.lock().unwrap().is_some());
        // 引数が読めない search は失敗し、直前の検索を消す
        // （索引を読めずに失敗したときも同じ経路で消す。テストでは起こしにくいので引数で確かめる）
        assert!(
            crate::mcp::call(
                &dp,
                "search",
                &args(serde_json::json!({ "query": "当番", "rank": "unknown" })),
            )
            .is_err()
        );
        assert!(dp.analytics().last_search.lock().unwrap().is_none());
        mcp_get(
            &dp,
            serde_json::json!({ "paths": ["spec/payment-errors.md"] }),
        );
        let v: serde_json::Value = serde_json::from_str(&log_json(&repo)).unwrap();
        let linked = v["days"]
            .as_object()
            .unwrap()
            .values()
            .any(|d| d["ai"]["search_open"] != serde_json::json!({}));
        assert!(!linked, "{v}");
    }
}
