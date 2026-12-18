//! 利用者ごとの記録（JSON）の型。SEARCH_ANALYTICS 4.4 の形。
//!
//! 値は回数でなく「その日に該当したものの集合」。集合なので和集合をとっても冪等。
//! 知らない項目は消さずに持ち回る（`deny_unknown_fields` は付けない）。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::day::parse_day_key;
use super::{Actor, Event, SCHEMA};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UserLog {
    pub schema: u64,
    #[serde(default)]
    pub user: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub days: BTreeMap<String, DayLog>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DayLog {
    #[serde(default)]
    pub human: ActorDay,
    #[serde(default)]
    pub ai: ActorDay,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActorDay {
    /// 検索語（正規形）→ その検索から開いたパスの集合
    #[serde(default)]
    pub search_open: BTreeMap<String, BTreeSet<String>>,
    #[serde(default)]
    pub open: BTreeSet<String>,
    #[serde(default)]
    pub zero: BTreeSet<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// 読めなかった理由。`Display` がそのまま警告の文言になる。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// JSON として読めない・形が違う
    Broken(String),
    /// schema が 1 でない（無い場合も含む）
    UnknownSchema(String),
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Broken(m) => write!(f, "記録の JSON が壊れています: {m}"),
            Self::UnknownSchema(m) => write!(f, "記録の schema が未対応です: {m}"),
        }
    }
}

impl std::error::Error for ParseError {}

impl ActorDay {
    fn union_with(&mut self, other: &ActorDay) -> bool {
        let mut changed = false;
        for (q, paths) in &other.search_open {
            // 空の集合だけのキーも和集合に含める
            changed |= !self.search_open.contains_key(q);
            let set = self.search_open.entry(q.clone()).or_default();
            for p in paths {
                changed |= set.insert(p.clone());
            }
        }
        for p in &other.open {
            changed |= self.open.insert(p.clone());
        }
        for q in &other.zero {
            changed |= self.zero.insert(q.clone());
        }
        changed
    }

    fn count_missing_from(&self, other: &ActorDay) -> usize {
        let pairs: usize = self
            .search_open
            .iter()
            .map(|(q, paths)| match other.search_open.get(q) {
                Some(o) => paths.difference(o).count(),
                None => paths.len(),
            })
            .sum();
        pairs
            + self.open.difference(&other.open).count()
            + self.zero.difference(&other.zero).count()
    }
}

impl UserLog {
    pub fn new(user: &str) -> Self {
        Self {
            schema: SCHEMA,
            user: user.to_string(),
            ..Self::default()
        }
    }

    /// 人間が `day`（`day_key` の形）に `queries` を 0 件で探した記録（テスト用）。
    #[cfg(test)]
    pub(crate) fn with_zero_queries(user: &str, day: &str, queries: &[&str]) -> Self {
        let mut l = Self::new(user);
        for q in queries {
            l.add(
                day,
                Actor::Human,
                &Event::Zero {
                    query: (*q).to_string(),
                },
            );
        }
        l
    }

    /// BOM を外し、schema が 1 であることを確かめてから型にする。
    pub fn parse(bytes: &[u8]) -> Result<Self, ParseError> {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let value: Value =
            serde_json::from_slice(bytes).map_err(|e| ParseError::Broken(e.to_string()))?;
        let obj = value
            .as_object()
            .ok_or_else(|| ParseError::Broken("先頭が JSON のオブジェクトではありません".into()))?;
        match obj.get("schema") {
            None => return Err(ParseError::UnknownSchema("schema がありません".into())),
            Some(v) if v.as_u64() == Some(SCHEMA) => {}
            Some(v) => return Err(ParseError::UnknownSchema(format!("schema = {v}"))),
        }
        serde_json::from_value(value).map_err(|e| ParseError::Broken(e.to_string()))
    }

    /// 整形（インデント 2・LF）して末尾に LF を付ける。同じ内容なら同じバイト列。
    pub fn to_json(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).expect("UserLog は JSON にできる");
        s.push('\n');
        s
    }

    /// 1 件足す。中身が変わったら true（同じものを足すと false）。
    /// `SearchOpen` は `search_open` だけに足す（`open` は別の `Open` で足す）。
    pub fn add(&mut self, day: &str, actor: Actor, ev: &Event) -> bool {
        let d = self.days.entry(day.to_string()).or_default();
        let a = match actor {
            Actor::Human => &mut d.human,
            Actor::Ai => &mut d.ai,
        };
        match ev {
            Event::Open { path } => a.open.insert(path.clone()),
            Event::SearchOpen { query, path } => a
                .search_open
                .entry(query.clone())
                .or_default()
                .insert(path.clone()),
            Event::Zero { query } => a.zero.insert(query.clone()),
        }
    }

    /// 和集合をとる（`other` の分を足す）。変わったら true。
    /// `user`・`updated_at`・知らない項目は `self` のまま。
    pub fn union_with(&mut self, other: &UserLog) -> bool {
        let mut changed = false;
        for (key, od) in &other.days {
            let existed = self.days.contains_key(key);
            let d = self.days.entry(key.clone()).or_default();
            changed |= !existed;
            changed |= d.human.union_with(&od.human);
            changed |= d.ai.union_with(&od.ai);
        }
        changed
    }

    /// 今日を含めて `keep_days` 日分だけ残す。日のキーが読めないものも落とす。変わったら true。
    pub fn prune(&mut self, today: i64, keep_days: i64) -> bool {
        let oldest = today - (keep_days - 1);
        let before = self.days.len();
        self.days
            .retain(|k, _| parse_day_key(k).is_some_and(|d| d >= oldest));
        self.days.len() != before
    }

    /// `self` にあって `other` に無い項目の数（未 push の件数。日・主体・種類ごとに数える）。
    pub fn count_missing_from(&self, other: &UserLog) -> usize {
        let empty = DayLog::default();
        self.days
            .iter()
            .map(|(k, d)| {
                let o = other.days.get(k).unwrap_or(&empty);
                d.human.count_missing_from(&o.human) + d.ai.count_missing_from(&o.ai)
            })
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::day::{day_index, day_key};

    const SAMPLE: &str = r#"{
  "schema": 1,
  "user": "moto060314",
  "updated_at": "2026-12-09T10:00:00Z",
  "days": {
    "2026-12-09": {
      "human": {
        "search_open": {
          "エラー 決済": ["spec/payment-errors.md"],
          "デプロイ 手順": ["ops/release.md"]
        },
        "open": ["spec/payment-errors.md", "ops/release.md", "ops/oncall.md"],
        "zero": ["カナリア"]
      },
      "ai": {
        "search_open": {
          "決済": ["spec/payment-errors.md", "spec/payment-flow.md"]
        },
        "open": ["spec/payment-errors.md", "spec/payment-flow.md"],
        "zero": []
      }
    }
  }
}"#;

    fn open(p: &str) -> Event {
        Event::Open { path: p.into() }
    }
    fn so(q: &str, p: &str) -> Event {
        Event::SearchOpen {
            query: q.into(),
            path: p.into(),
        }
    }

    #[test]
    fn add_twice_reports_change_once() {
        let mut l = UserLog::new("u");
        assert!(l.add("2026-12-09", Actor::Ai, &open("a.md")));
        assert!(!l.add("2026-12-09", Actor::Ai, &open("a.md")));
        assert!(l.add("2026-12-09", Actor::Ai, &so("q", "a.md")));
        assert!(!l.add("2026-12-09", Actor::Ai, &so("q", "a.md")));
        // 主体が違えば別
        assert!(l.add("2026-12-09", Actor::Human, &open("a.md")));
        assert!(l.add("2026-12-10", Actor::Ai, &open("a.md")));
    }

    #[test]
    fn union_is_idempotent_and_order_independent() {
        let mut a = UserLog::new("u");
        a.add("2026-12-08", Actor::Human, &open("x.md"));
        a.add("2026-12-09", Actor::Ai, &so("q", "x.md"));
        let mut b = UserLog::new("u");
        b.add("2026-12-09", Actor::Ai, &so("q", "y.md"));
        b.add("2026-12-09", Actor::Human, &open("z.md"));

        let mut ab = a.clone();
        assert!(ab.union_with(&b));
        let mut ba = b.clone();
        assert!(ba.union_with(&a));
        assert_eq!(ab.days, ba.days);

        let before = ab.clone();
        assert!(!ab.union_with(&b));
        assert!(!ab.union_with(&a));
        assert!(!ab.union_with(&before));
        assert_eq!(ab, before);
    }

    #[test]
    fn union_keeps_empty_day_and_key() {
        let a = UserLog::parse(SAMPLE.as_bytes()).unwrap();
        let mut e = UserLog::new("u");
        assert!(e.union_with(&a));
        assert_eq!(e.days, a.days);
        let mut empty_day = UserLog::new("u");
        empty_day
            .days
            .insert("2026-12-01".into(), DayLog::default());
        let mut t = UserLog::new("u");
        assert!(t.union_with(&empty_day));
        assert!(!t.union_with(&empty_day));
    }

    #[test]
    fn prune_keeps_89_days_ago_and_drops_90() {
        let today = day_index(1_796_990_400_000);
        let mut l = UserLog::new("u");
        for n in [0, 89, 90, 200] {
            l.add(&day_key(today - n), Actor::Human, &open("a.md"));
        }
        l.days.insert("not-a-day".into(), DayLog::default());
        l.days.insert("2026-02-30".into(), DayLog::default());
        // 未来の日は残る
        l.add(&day_key(today + 1), Actor::Human, &open("a.md"));
        assert!(l.prune(today, 90));
        let keys: Vec<_> = l.days.keys().cloned().collect();
        assert_eq!(
            keys,
            vec![day_key(today - 89), day_key(today), day_key(today + 1)]
        );
        assert!(!l.prune(today, 90));
    }

    #[test]
    fn parse_rejects_bad_schema_and_json() {
        for b in [
            &br#"{"user":"a"}"#[..],
            br#"{"schema":2}"#,
            br#"{"schema":"1"}"#,
        ] {
            assert!(matches!(
                UserLog::parse(b),
                Err(ParseError::UnknownSchema(_))
            ));
        }
        for b in [&b"{broken"[..], b"", b"[]", br#"{"schema":1,"days":5}"#] {
            assert!(matches!(UserLog::parse(b), Err(ParseError::Broken(_))));
        }
        assert!(!ParseError::Broken("x".into()).to_string().is_empty());
    }

    #[test]
    fn parse_accepts_bom() {
        let mut bytes = b"\xEF\xBB\xBF".to_vec();
        bytes.extend_from_slice(SAMPLE.as_bytes());
        assert_eq!(
            UserLog::parse(&bytes).unwrap(),
            UserLog::parse(SAMPLE.as_bytes()).unwrap()
        );
    }

    #[test]
    fn unknown_fields_survive_round_trip() {
        let src = r#"{"schema":1,"user":"u","future":{"a":1},
          "days":{"2026-12-09":{"note":"x","human":{"open":["a.md"],"extra2":[1]},"ai":{}}}}"#;
        let l = UserLog::parse(src.as_bytes()).unwrap();
        let out: Value = serde_json::from_str(&l.to_json()).unwrap();
        assert_eq!(out["future"]["a"], 1);
        assert_eq!(out["days"]["2026-12-09"]["note"], "x");
        assert_eq!(out["days"]["2026-12-09"]["human"]["extra2"][0], 1);
        // 書き出しは空でも 3 つの項目を持つ
        assert_eq!(
            out["days"]["2026-12-09"]["ai"]["zero"],
            serde_json::json!([])
        );
        assert_eq!(UserLog::parse(l.to_json().as_bytes()).unwrap(), l);
    }

    #[test]
    fn sample_round_trips_and_is_deterministic() {
        let l = UserLog::parse(SAMPLE.as_bytes()).unwrap();
        assert_eq!(l.user, "moto060314");
        assert_eq!(l.updated_at.as_deref(), Some("2026-12-09T10:00:00Z"));
        let day = &l.days["2026-12-09"];
        assert_eq!(day.human.open.len(), 3);
        assert_eq!(day.ai.search_open["決済"].len(), 2);
        assert!(day.ai.zero.is_empty());
        let json = l.to_json();
        assert_eq!(UserLog::parse(json.as_bytes()).unwrap(), l);
        assert_eq!(json, l.to_json());
        assert!(json.ends_with("}\n") && !json.ends_with("\n\n"));
        assert!(!json.contains('\r'));
        // 並べ替えて作っても同じバイト列
        let mut m = UserLog::new("moto060314");
        m.updated_at = l.updated_at.clone();
        assert!(m.union_with(&l));
        assert_eq!(m.to_json(), json);
        // updated_at が無ければ出さない
        assert!(!UserLog::new("u").to_json().contains("updated_at"));
    }

    #[test]
    fn count_missing_from_counts_items() {
        let mut a = UserLog::new("u");
        a.add("2026-12-09", Actor::Human, &open("a.md"));
        a.add("2026-12-09", Actor::Human, &open("b.md"));
        a.add("2026-12-09", Actor::Ai, &so("q", "a.md"));
        a.add("2026-12-09", Actor::Ai, &so("q", "b.md"));
        a.add("2026-12-10", Actor::Ai, &open("c.md"));
        assert_eq!(a.count_missing_from(&UserLog::new("u")), 5);
        assert_eq!(a.count_missing_from(&a.clone()), 0);
        let mut b = UserLog::new("u");
        b.add("2026-12-09", Actor::Human, &open("a.md"));
        b.add("2026-12-09", Actor::Ai, &so("q", "a.md"));
        b.add("2026-12-09", Actor::Ai, &open("a.md"));
        assert_eq!(a.count_missing_from(&b), 3);
        // 逆向きは自分にあって相手に無いものだけ
        assert_eq!(b.count_missing_from(&a), 1);
    }
}
