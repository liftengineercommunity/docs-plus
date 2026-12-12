//! 食い違いの判断（MCP_DESIGN 5章）。docs- の conflict.rs から移植した。
//!
//! AI は食い違いを見つけても自分で直さない。`report_conflict` で記録し、判断は人間が行う。
//!
//! - 判断の記録はローカルの状態 DB に置く。PR の説明（コミットメッセージ）にも固定フォーマットで残る。
//! - `keep_both` だけはリポジトリの `.docs-plus/decisions/<ペアのハッシュ>.yml` に判断ごとに1ファイルで置き、
//!   同じ PR に含める。マージされれば全員に届き、別のメンバーが同じ組を聞かれなくなる。

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Code, Error, Result};
use crate::git::Git;
use crate::index::Index;
use crate::state::now_ms;

/// `keep_both` の判断を置くフォルダ（リポジトリのルートから）。
pub const DECISIONS_DIR: &str = ".docs-plus/decisions";

/// 人間の判断。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    /// 新しい方に合わせて古い方を直す（同じ group で1つの PR にまとめる）
    AlignOld,
    /// 両方残す（前提が違う）
    KeepBoth,
    /// 新しい方を書かない
    DropNew,
    /// 保留。書き込みは続け、PR に「未判断」と明記する。リーダーがマージ前に決める
    Defer,
}

impl Decision {
    pub const ALL: [Decision; 4] = [
        Decision::AlignOld,
        Decision::KeepBoth,
        Decision::DropNew,
        Decision::Defer,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Decision::AlignOld => "align_old",
            Decision::KeepBoth => "keep_both",
            Decision::DropNew => "drop_new",
            Decision::Defer => "defer",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Decision::AlignOld => "新しい方に合わせて古い方を直す",
            Decision::KeepBoth => "両方残す（前提が違う）",
            Decision::DropNew => "新しい方を書かない",
            Decision::Defer => "保留（リーダーがマージ前に決める）",
        }
    }

    pub fn parse(s: &str) -> Option<Decision> {
        Decision::ALL.into_iter().find(|d| d.as_str() == s)
    }

    /// 判断を受けて AI がすること。
    pub fn next_step(self, c: &Conflict) -> String {
        let review = format!(
            "review の {} に verdict: conflict, conflict_id: {} を入れる",
            c.path_old, c.id
        );
        match self {
            Decision::AlignOld => format!(
                "書き込みを続けてください（{review}）。group を付けて書き、続けて {} も同じ group で update して新しい内容に合わせてください（1つの PR にまとまります）。",
                c.path_old
            ),
            Decision::KeepBoth => format!(
                "両方残します。書き込みを続けてください（{review}）。判断は .docs-plus/decisions/ に記録され、同じ PR に入ります。どちらがどの前提で正しいかを本文に書き添えることを勧めます。"
            ),
            Decision::DropNew => {
                "メンバーが「新しい方を書かない」を選びました。書き込みはやめてください。".into()
            }
            Decision::Defer => format!(
                "保留になりました。書き込みは続けてかまいません（{review}）。PR に「未判断」と記録され、リーダーがマージ前に決めます。"
            ),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Conflict {
    pub id: i64,
    /// 新しく書こうとした側
    pub path_new: String,
    /// 既存の側
    pub path_old: String,
    pub description: String,
    /// open（判断待ち・保留）/ resolved
    pub status: &'static str,
    pub decision: Option<Decision>,
    pub note: Option<String>,
    #[serde(skip)]
    pub blob_new: Option<String>,
    #[serde(skip)]
    pub blob_old: Option<String>,
    /// UNIX ミリ秒
    pub created_at_ms: i64,
    pub decided_at_ms: Option<i64>,
}

const COLUMNS: &str = "id, path_new, path_old, description, decision, note, blob_new, blob_old, created_at_ms, decided_at_ms";

fn from_row(r: &Row) -> rusqlite::Result<Conflict> {
    let decision = r
        .get::<_, Option<String>>(4)?
        .as_deref()
        .and_then(Decision::parse);
    Ok(Conflict {
        id: r.get(0)?,
        path_new: r.get(1)?,
        path_old: r.get(2)?,
        description: r.get(3)?,
        status: match decision {
            None | Some(Decision::Defer) => "open",
            Some(_) => "resolved",
        },
        decision,
        note: r.get(5)?,
        blob_new: r.get(6)?,
        blob_old: r.get(7)?,
        created_at_ms: r.get(8)?,
        decided_at_ms: r.get(9)?,
    })
}

pub fn get_conflict(conn: &Connection, id: i64) -> Result<Option<Conflict>> {
    Ok(conn
        .query_row(
            &format!("SELECT {COLUMNS} FROM conflict WHERE id = ?1"),
            [id],
            from_row,
        )
        .optional()?)
}

/// 食い違いを記録する。同じ組の未解決のものがあれば、それを返す（聞き直し用）。
pub fn open_conflict(
    conn: &Connection,
    path_new: &str,
    path_old: &str,
    description: &str,
) -> Result<Conflict> {
    if description.trim().is_empty() {
        return Err(Error::invalid(
            "description（何が食い違うか）は必須です。両方の主張を短く書いてください",
        ));
    }
    if path_new == path_old {
        return Err(Error::invalid(format!(
            "同じ文書どうしの食い違いは記録できません: {path_new}"
        )));
    }
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM conflict WHERE (decision IS NULL OR decision = 'defer')
             AND ((path_new = ?1 AND path_old = ?2) OR (path_new = ?2 AND path_old = ?1))
             ORDER BY id DESC LIMIT 1",
            params![path_new, path_old],
            |r| r.get(0),
        )
        .optional()?;
    let id = match existing {
        Some(id) => id,
        None => {
            conn.execute(
                "INSERT INTO conflict (path_new, path_old, description, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
                params![path_new, path_old, description.trim(), now_ms()],
            )?;
            conn.last_insert_rowid()
        }
    };
    Ok(get_conflict(conn, id)?.expect("記録したばかりの食い違い"))
}

/// 人間の判断を記録する。判断したときのそれぞれの blob も残す（内容が変わったら判断は無効）。
pub fn resolve_conflict(
    conn: &Connection,
    index: &Index,
    id: i64,
    decision: Decision,
    note: Option<&str>,
) -> Result<Conflict> {
    let Some(c) = get_conflict(conn, id)? else {
        return Err(Error::new(
            Code::NotFound,
            format!("食い違いが見つかりません: {id}"),
        ));
    };
    let blob = |p: &str| index.get(p).map(|d| d.blob.clone());
    conn.execute(
        "UPDATE conflict SET decision = ?1, note = ?2, blob_new = ?3, blob_old = ?4, decided_at_ms = ?5 WHERE id = ?6",
        params![
            decision.as_str(),
            note.map(str::trim).filter(|n| !n.is_empty()),
            blob(&c.path_new),
            blob(&c.path_old),
            now_ms(),
            id
        ],
    )?;
    Ok(get_conflict(conn, id)?.expect("更新したばかりの食い違い"))
}

/// 未解決（判断待ち・保留）の食い違い。
pub fn open_conflicts(conn: &Connection) -> Result<Vec<Conflict>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM conflict WHERE decision IS NULL OR decision = 'defer' ORDER BY created_at_ms, id"
    ))?;
    let rows = stmt.query_map([], from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// `keep_both` の判断ファイルの中身。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KeepBothFile {
    pub decision: String,
    /// 2つのパス（名前順）
    pub pair: [String; 2],
    /// 判断したときのそれぞれの blob（pair と同じ順）。どちらかが変わったら無効（また聞く）
    pub blobs: [String; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// 2つのパスを並べ替えてつないだものから作る、判断ファイルの名前（どちらの向きでも同じ）。
pub fn pair_file(a: &str, b: &str) -> String {
    let (x, y) = if a <= b { (a, b) } else { (b, a) };
    let digest = Sha256::digest(format!("{x}\n{y}").as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("{DECISIONS_DIR}/{hex}.yml")
}

/// 判断ファイルを作る。返り値は（リポジトリのルートからのパス, 中身）。
pub fn keep_both_file(
    a: &str,
    blob_a: &str,
    b: &str,
    blob_b: &str,
    note: Option<&str>,
) -> Result<(String, String)> {
    let ((x, bx), (y, by)) = if a <= b {
        ((a, blob_a), (b, blob_b))
    } else {
        ((b, blob_b), (a, blob_a))
    };
    let file = KeepBothFile {
        decision: "keep_both".into(),
        pair: [x.to_string(), y.to_string()],
        blobs: [bx.to_string(), by.to_string()],
        note: note.map(str::to_string),
    };
    let yaml = serde_saphyr::to_string(&file)
        .map_err(|e| Error::internal(format!("判断ファイルを書けません: {e}")))?;
    Ok((pair_file(a, b), yaml))
}

/// 「両方残す」と判断済みで、相手の内容が判断したときのままの相手（同じことを聞き直さない）。
///
/// リポジトリの判断ファイル（公開ブランチの `commit` の分）と、ローカルの判断の両方を見る。
pub fn keep_both_partners(
    conn: &Connection,
    git: &Git,
    commit: Option<&str>,
    index: &Index,
    path: &str,
) -> Result<HashSet<String>> {
    let current = |p: &str| index.get(p).map(|d| d.blob.clone());
    let mut out = HashSet::new();

    if let Some(commit) = commit {
        let entries = git.ls_tree(commit, DECISIONS_DIR)?;
        let oids: Vec<String> = entries.iter().map(|e| e.oid.clone()).collect();
        let blobs = git.read_blobs(&oids)?;
        for e in &entries {
            let Some(f) = blobs
                .get(&e.oid)
                .and_then(|b| std::str::from_utf8(b).ok())
                .and_then(|s| serde_saphyr::from_str::<KeepBothFile>(s).ok())
            else {
                continue;
            };
            if f.decision != "keep_both" {
                continue;
            }
            let (partner, partner_blob) = if f.pair[0] == path {
                (&f.pair[1], &f.blobs[1])
            } else if f.pair[1] == path {
                (&f.pair[0], &f.blobs[0])
            } else {
                continue;
            };
            if current(partner).as_ref() == Some(partner_blob) {
                out.insert(partner.clone());
            }
        }
    }

    let mut stmt = conn.prepare(
        "SELECT path_new, path_old, blob_new, blob_old FROM conflict
         WHERE decision = 'keep_both' AND (path_new = ?1 OR path_old = ?1)",
    )?;
    let rows = stmt.query_map([path], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
        ))
    })?;
    for row in rows {
        let (new, old, blob_new, blob_old) = row?;
        let (partner, recorded) = if new == path {
            (old, blob_old)
        } else {
            (new, blob_new)
        };
        // 相手がまだ公開ブランチに無い（書いている途中の文書）なら、判断のときも無かったはず
        if current(&partner) == recorded {
            out.insert(partner);
        }
    }
    Ok(out)
}

/// ローカルで「両方残す」と判断した、`path` を含む食い違い。
pub fn local_keep_both(conn: &Connection, path: &str) -> Result<Vec<Conflict>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM conflict WHERE decision = 'keep_both' AND (path_new = ?1 OR path_old = ?1) ORDER BY id"
    ))?;
    let rows = stmt.query_map([path], from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::open_in_memory;

    #[test]
    fn records_and_resolves() {
        let conn = open_in_memory().unwrap();
        let idx = Index::default();
        let c = open_conflict(&conn, "a.md", "b.md", "手順が違う").unwrap();
        assert_eq!(c.status, "open");
        // 同じ組は同じ食い違いになる（向きが逆でも）
        assert_eq!(open_conflict(&conn, "b.md", "a.md", "再").unwrap().id, c.id);
        assert_eq!(open_conflicts(&conn).unwrap().len(), 1);
        assert!(open_conflict(&conn, "a.md", "a.md", "x").is_err());
        assert!(open_conflict(&conn, "a.md", "c.md", " ").is_err());

        // 保留は未解決のまま
        let deferred = resolve_conflict(&conn, &idx, c.id, Decision::Defer, None).unwrap();
        assert_eq!(deferred.status, "open");
        assert_eq!(deferred.decision, Some(Decision::Defer));

        let done =
            resolve_conflict(&conn, &idx, c.id, Decision::KeepBoth, Some("OS が違う")).unwrap();
        assert_eq!(done.status, "resolved");
        assert!(open_conflicts(&conn).unwrap().is_empty());
        assert!(done.next_step_text().contains("decisions"));
        assert!(resolve_conflict(&conn, &idx, 999, Decision::KeepBoth, None).is_err());
    }

    impl Conflict {
        fn next_step_text(&self) -> String {
            self.decision.unwrap().next_step(self)
        }
    }

    #[test]
    fn pair_file_is_order_independent() {
        assert_eq!(pair_file("a.md", "b.md"), pair_file("b.md", "a.md"));
        assert_ne!(pair_file("a.md", "b.md"), pair_file("a.md", "c.md"));
        let (path, yaml) = keep_both_file("z.md", "2", "a.md", "1", Some("前提が違う")).unwrap();
        assert!(path.starts_with(".docs-plus/decisions/"));
        let f: KeepBothFile = serde_saphyr::from_str(&yaml).unwrap();
        assert_eq!(f.pair, ["a.md".to_string(), "z.md".to_string()]);
        assert_eq!(f.blobs, ["1".to_string(), "2".to_string()]);
    }
}
