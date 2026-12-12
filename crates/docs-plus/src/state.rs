//! ローカルの状態データ（SQLite・WAL）。clone ごとに `.git/docs-plus/state.sqlite3` に置く（リポジトリには入らない）。
//!
//! - v1: [documents/db_schema.sql](../../../documents/db_schema.sql) をそのまま流す（DB_DESIGN と実装を1つにする）。
//! - v2: 食い違いの判断（`conflict`）と書く前の確認（`write_check`）。OPEN_DECISIONS #4 の提案どおり。
//!
//! 状態データは「コピー」で、消えても作り直せる（SPEC 原則5）。失うのは食い違いの判断の途中経過だけ。

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::error::Result;

const SCHEMA_V1: &str = include_str!("../../../documents/db_schema.sql");

const SCHEMA_V2: &str = "
BEGIN IMMEDIATE;

-- 文書どうしの食い違い。AI が見つけて記録し、判断は人間が行う（MCP_DESIGN 5章）
CREATE TABLE conflict (
    id INTEGER PRIMARY KEY,
    path_new TEXT NOT NULL CHECK (length(path_new) > 0),
    path_old TEXT NOT NULL CHECK (length(path_old) > 0),
    -- 判断したときのそれぞれの blob。どちらかの内容が変わったら判断は無効（また聞く）
    blob_new TEXT,
    blob_old TEXT,
    description TEXT NOT NULL CHECK (length(description) > 0),
    -- NULL は判断待ち。defer は保留（判断待ちのまま残る）
    decision TEXT CHECK (decision IN ('align_old', 'keep_both', 'drop_new', 'defer')),
    note TEXT,
    created_at_ms INTEGER NOT NULL CHECK (created_at_ms >= 0),
    decided_at_ms INTEGER CHECK (decided_at_ms >= 0),
    CHECK (path_new <> path_old),
    CHECK ((decision IS NULL) = (decided_at_ms IS NULL))
) STRICT;

CREATE INDEX conflict_open ON conflict (path_new, path_old)
    WHERE decision IS NULL OR decision = 'defer';

-- 書く前の確認（MCP_DESIGN 4章）。check_token は1時間有効
CREATE TABLE write_check (
    token TEXT PRIMARY KEY,
    op TEXT NOT NULL CHECK (op IN ('add', 'update', 'delete')),
    -- 書こうとしている内容の指紋。内容が変わったら token は使えない
    args_hash TEXT NOT NULL,
    -- align_old のとき、同じ group の後続の書き込みにも使える
    group_name TEXT,
    -- 確認を求めた候補のパス（JSON の配列）
    candidates TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL CHECK (created_at_ms >= 0)
) STRICT;

PRAGMA user_version = 2;

COMMIT;
";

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
        conn.execute_batch(SCHEMA_V2)?;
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
}
