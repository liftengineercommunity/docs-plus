//! ローカルの状態データ（SQLite・WAL）。clone ごとに `.git/docs-plus/state.sqlite3` に置く（リポジトリには入らない）。
//!
//! [documents/db_schema.sql](../../../documents/db_schema.sql) と、その後の migration
//! （[documents/db_migration_2.sql](../../../documents/db_migration_2.sql) …）をそのまま流す
//! （DB_DESIGN と実装を1つにする）。`user_version` が足りないものだけを順に流す。
//! テーブルは、スター（OPEN_DECISIONS #18）のほかは足さない（OPEN_DECISIONS #4）。食い違いは `.git/docs-plus/conflicts/` のファイル、
//! `check_token` は保存しないハッシュで持つ。
//!
//! 状態データは「コピー」で、消えても作り直せる（SPEC 原則5）。スターだけは例外で、消えると失われる。

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::error::Result;

const SCHEMA_V1: &str = include_str!("../../../documents/db_schema.sql");
const MIGRATION_2: &str = include_str!("../../../documents/db_migration_2.sql");

/// 書き込み系がロックを待つ時間（OPEN_DECISIONS #6）。
pub const BUSY_TIMEOUT: Duration = Duration::from_secs(10);

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 状態 DB を開き、必要なら形を最新にする。
pub fn open(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let conn = Connection::open(path)?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    migrate(&conn)?;
    Ok(conn)
}

/// メモリ上の状態 DB（テスト用）。
pub fn open_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    migrate(&conn)?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version < 1 {
        conn.execute_batch(SCHEMA_V1)?;
    }
    if version < 2 {
        conn.execute_batch(MIGRATION_2)?;
    }
    Ok(())
}

/// fetch の状態（`as_of` の材料）。
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FetchState {
    /// ok / failed / not_yet（一度も fetch していない。DB_DESIGN の「未実行」）
    pub status: &'static str,
    /// 直近の fetch が終わった時刻（UNIX ミリ秒）
    pub finished_at_ms: Option<i64>,
    pub error: Option<String>,
    /// 最後に成功した時刻
    pub last_success_at_ms: Option<i64>,
}

pub fn fetch_state(conn: &Connection) -> Result<FetchState> {
    let row = conn
        .query_row(
            "SELECT outcome, finished_at_ms, error_code, last_success_at_ms FROM fetch_state WHERE singleton = 1",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .optional()?;
    Ok(match row {
        None => FetchState {
            status: "not_yet",
            finished_at_ms: None,
            error: None,
            last_success_at_ms: None,
        },
        Some((outcome, at, err, last)) => FetchState {
            status: if outcome == "ok" { "ok" } else { "failed" },
            finished_at_ms: Some(at),
            error: err,
            last_success_at_ms: last,
        },
    })
}

/// fetch の結果を記録する。成功なら `origin_head` に origin の公開ブランチの先頭を渡す。
pub fn record_fetch(conn: &Connection, result: std::result::Result<&str, &str>) -> Result<()> {
    let now = now_ms();
    match result {
        Ok(origin_head) => {
            conn.execute(
                "INSERT INTO fetch_state (singleton, finished_at_ms, outcome, error_code, last_success_at_ms, last_origin_head_oid)
                 VALUES (1, ?1, 'ok', NULL, ?1, ?2)
                 ON CONFLICT(singleton) DO UPDATE SET finished_at_ms = ?1, outcome = 'ok', error_code = NULL,
                     last_success_at_ms = ?1, last_origin_head_oid = ?2",
                params![now, origin_head],
            )?;
        }
        Err(error) => {
            conn.execute(
                "INSERT INTO fetch_state (singleton, finished_at_ms, outcome, error_code)
                 VALUES (1, ?1, 'failed', ?2)
                 ON CONFLICT(singleton) DO UPDATE SET finished_at_ms = ?1, outcome = 'failed', error_code = ?2",
                params![now, error],
            )?;
        }
    }
    Ok(())
}

/// push で origin の公開ブランチが進んだときに、最後の fetch で記録した origin の先頭を `origin_head` に直す。
/// 最後の fetch が成功しているときだけ（失敗の記録は変えない）。時刻は変えない（fetch はしていないので）。
pub fn update_origin_head(conn: &Connection, origin_head: &str) -> Result<()> {
    conn.execute(
        "UPDATE fetch_state SET last_origin_head_oid = ?1 WHERE singleton = 1 AND outcome = 'ok'",
        params![origin_head],
    )?;
    Ok(())
}

/// スター（自分用の目印。OPEN_DECISIONS #18・SPEC 5.10）。`path` は文書フォルダからの相対パス。
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Star {
    pub path: String,
    pub starred_at_ms: i64,
}

/// スターを付ける。すでに付いていれば何もしない（付けた時刻は変えない）。
/// 返り値は（そのスター, 今回付けたか）。
pub fn add_star(conn: &Connection, path: &str, now_ms: i64) -> Result<(Star, bool)> {
    let added = conn.execute(
        "INSERT INTO star (path, starred_at_ms) VALUES (?1, ?2) ON CONFLICT(path) DO NOTHING",
        params![path, now_ms],
    )? == 1;
    let starred_at_ms = conn.query_row(
        "SELECT starred_at_ms FROM star WHERE path = ?1",
        [path],
        |r| r.get(0),
    )?;
    Ok((
        Star {
            path: path.to_string(),
            starred_at_ms,
        },
        added,
    ))
}

/// スターを外す。返り値は、付いていたか。
pub fn remove_star(conn: &Connection, path: &str) -> Result<bool> {
    Ok(conn.execute("DELETE FROM star WHERE path = ?1", [path])? == 1)
}

/// スターの一覧（付けた時刻が新しい順）。
pub fn list_stars(conn: &Connection) -> Result<Vec<Star>> {
    let mut stmt =
        conn.prepare("SELECT path, starred_at_ms FROM star ORDER BY starred_at_ms DESC, path")?;
    let rows = stmt.query_map([], |r| {
        Ok(Star {
            path: r.get(0)?,
            starred_at_ms: r.get(1)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_and_records_fetch() {
        let conn = open_in_memory().unwrap();
        let v: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, 2);
        assert_eq!(fetch_state(&conn).unwrap().status, "not_yet");

        let head = "a".repeat(40);
        record_fetch(&conn, Ok(&head)).unwrap();
        let s = fetch_state(&conn).unwrap();
        assert_eq!(s.status, "ok");
        assert!(s.error.is_none());

        record_fetch(&conn, Err("offline")).unwrap();
        let s = fetch_state(&conn).unwrap();
        assert_eq!(s.status, "failed");
        assert_eq!(s.error.as_deref(), Some("offline"));
        // 最後に成功した時刻は残る
        assert!(s.last_success_at_ms.is_some());
    }

    #[test]
    fn reopening_keeps_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x/state.sqlite3");
        let conn = open(&path).unwrap();
        record_fetch(&conn, Err("offline")).unwrap();
        drop(conn);
        let conn = open(&path).unwrap();
        assert_eq!(fetch_state(&conn).unwrap().status, "failed");
    }

    fn user_version(conn: &Connection) -> i64 {
        conn.pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap()
    }

    fn has_star_table(conn: &Connection) -> bool {
        conn.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type = 'table' AND name = 'star'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            == 1
    }

    /// シナリオ: 新しく作った状態 DB でスターの表が使える
    #[test]
    fn new_database_has_the_star_table() {
        // 前提: 状態 DB がまだ無い
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite3");
        // もし: docs+ が初めて状態 DB を開く
        let conn = open(&path).unwrap();
        // ならば: user_version が 2 になり、star テーブルがある
        assert_eq!(user_version(&conn), 2);
        assert!(has_star_table(&conn));
        conn.execute(
            "INSERT INTO star (path, starred_at_ms) VALUES ('ops/oncall.md', 1)",
            [],
        )
        .unwrap();
    }

    /// シナリオ: 前のバージョンの DB が壊れずに上がる
    #[test]
    fn version_1_database_is_upgraded_keeping_the_fetch_record() {
        // 前提: user_version = 1 の状態 DB があり、fetch の記録が入っている
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite3");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(SCHEMA_V1).unwrap();
            assert_eq!(user_version(&conn), 1);
            assert!(!has_star_table(&conn));
            record_fetch(&conn, Err("offline")).unwrap();
        }
        let before = fetch_state(&Connection::open(&path).unwrap()).unwrap();
        // もし: 新しい docs+ で開く
        let conn = open(&path).unwrap();
        // ならば: user_version が 2 になり、star テーブルが足され、fetch の記録はそのまま残る
        assert_eq!(user_version(&conn), 2);
        assert!(has_star_table(&conn));
        assert_eq!(fetch_state(&conn).unwrap(), before);
        assert_eq!(before.error.as_deref(), Some("offline"));
    }

    #[test]
    fn star_table_follows_the_check_style() {
        let conn = open_in_memory().unwrap();
        let insert = |path: &str, at: i64| {
            conn.execute(
                "INSERT INTO star (path, starred_at_ms) VALUES (?1, ?2)",
                params![path, at],
            )
        };
        assert!(insert("", 1).is_err());
        assert!(insert("a.md", -1).is_err());
        insert("a.md", 1).unwrap();
        assert!(insert("a.md", 2).is_err());
        // STRICT: 時刻に文字列は入らない
        assert!(
            conn.execute(
                "INSERT INTO star (path, starred_at_ms) VALUES ('b.md', 'now')",
                [],
            )
            .is_err()
        );
    }

    #[test]
    fn migration_2_can_run_twice() {
        // 2 つのプロセスが同時に user_version = 1 を読んで、続けて流しても壊れない
        let conn = open_in_memory().unwrap();
        conn.execute_batch(MIGRATION_2).unwrap();
        assert_eq!(user_version(&conn), 2);
    }

    #[test]
    fn adds_removes_and_lists_stars() {
        let conn = open_in_memory().unwrap();
        assert!(list_stars(&conn).unwrap().is_empty());

        let (s, added) = add_star(&conn, "ops/oncall.md", 10).unwrap();
        assert!(added);
        assert_eq!(s.starred_at_ms, 10);
        // もう一度付けても、付けた時刻は変えない
        let (s, added) = add_star(&conn, "ops/oncall.md", 20).unwrap();
        assert!(!added);
        assert_eq!(s.starred_at_ms, 10);

        add_star(&conn, "a.md", 30).unwrap();
        let paths: Vec<String> = list_stars(&conn)
            .unwrap()
            .into_iter()
            .map(|s| s.path)
            .collect();
        assert_eq!(paths, vec!["a.md", "ops/oncall.md"]);

        assert!(remove_star(&conn, "a.md").unwrap());
        assert!(!remove_star(&conn, "a.md").unwrap());
        assert_eq!(list_stars(&conn).unwrap().len(), 1);
    }
}
