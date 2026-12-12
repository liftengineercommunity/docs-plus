//! 記録の入口（`record_events`・`record_get`）と、ロックを持つ人が保留分を書く関数。
//!
//! 入口は `Err` を返さず `RecordOutcome` にする。失敗は `tracing::warn!`（stderr）に出す。
//! 記録のロックは `RECORD_LOCK_WAIT` だけ待ち、取れなければプロセス内の保留に残す。

use crate::app::{DocsPlus, iso8601};
use crate::docs::{GetParams, GetResult};
use crate::error::{Error, Result};
use crate::write::WriteLock;

use super::day::{day_index, day_key};
use super::log::UserLog;
use super::store::{read_local, write_local};
use super::{Actor, Event, KEEP_DAYS, Pending, RECORD_LOCK_WAIT};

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
            Ok(mut pending) => pending.extend(events.into_iter().map(|event| Pending {
                day: day.clone(),
                actor,
                event,
            })),
            Err(_) => return fail("記録の保留のロックが壊れています".to_string()),
        }
        let dir = match self.cfg.state_dir() {
            Ok(d) => d,
            Err(e) => return fail(e.to_string()),
        };
        match WriteLock::try_acquire(&dir, RECORD_LOCK_WAIT) {
            Ok(Some(lock)) => match self.write_pending_locked(&lock, now_ms) {
                Ok(outcome) => outcome,
                Err(e) => fail(e.to_string()),
            },
            Ok(None) => RecordOutcome::Deferred,
            Err(e) => fail(e.to_string()),
        }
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
        let events: Vec<Event> = match self.index() {
            Ok(idx) => r
                .docs
                .iter()
                .map(|d| d.summary.path.as_str())
                .filter(|path| idx.get(path).is_some())
                .map(|path| Event::Open {
                    path: path.to_string(),
                })
                .collect(),
            Err(e) => return fail(e.to_string()),
        };
        if events.is_empty() {
            return RecordOutcome::Unchanged;
        }
        self.record_events(actor, events, now_ms)
    }

    /// 保留分を全部ローカルの記録に書く。呼び出し側が `WriteLock` を持っていること。
    /// 保留分を取り出してから書くので、失敗したときその分は戻さない（壊れた記録は利用者が作り直す）。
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
        let git = &self.cfg.git;
        let local = read_local(git, &self.cfg.user)?;
        let mut log = local.log;
        let mut changed = false;
        for p in &pending {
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
        assert!(start.elapsed() < Duration::from_secs(1));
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
}
