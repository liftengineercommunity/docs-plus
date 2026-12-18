//! 食い違いの判断（MCP_DESIGN 5章）。docs- の conflict.rs から移植した。
//!
//! AI は食い違いを見つけても自分で直さない。`report_conflict` で記録し、判断は人間が行う。
//!
//! 保存先（OPEN_DECISIONS #4。SQLite にはテーブルを足さない）:
//!
//! - 食い違いは1件ずつ `.git/docs-plus/conflicts/<id>.yml` にローカルのファイルとして置く（コミットしない）。
//! - 判断が書き込みのコミットメッセージ（固定フォーマット）に残った時点で、ファイルを消す。
//!   `keep_both` はリポジトリの `.docs-plus/decisions/<ペアのハッシュ>.yml` に移して同じ PR に含める。
//!   マージされれば全員に届き、別のメンバーが同じ組を聞かれなくなる。
//! - `drop_new` は書き込まないのでコミットに残らない。判断した時点で消す。
//! - `status` の `open_conflicts` は、このフォルダのうち判断待ち・保留のファイルを数える。

use std::collections::HashSet;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Code, Error, Result};
use crate::fsutil;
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conflict {
    pub id: i64,
    /// 新しく書こうとした側
    pub path_new: String,
    /// 既存の側
    pub path_old: String,
    pub description: String,
    /// open（判断待ち・保留）/ resolved。ファイルには書かず、decision から決める
    #[serde(skip_deserializing, default = "open_status")]
    pub status: &'static str,
    #[serde(default)]
    pub decision: Option<Decision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// 判断したときのそれぞれの blob。どちらかの内容が変わったら判断は無効（また聞く）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_new: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob_old: Option<String>,
    /// UNIX ミリ秒
    pub created_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at_ms: Option<i64>,
}

fn open_status() -> &'static str {
    "open"
}

impl Conflict {
    fn is_open(&self) -> bool {
        matches!(self.decision, None | Some(Decision::Defer))
    }

    fn fix_status(mut self) -> Self {
        self.status = if self.is_open() { "open" } else { "resolved" };
        self
    }
}

/// 食い違いのファイルを置くフォルダ（`.git/docs-plus/conflicts`）。
#[derive(Debug, Clone)]
pub struct ConflictStore {
    dir: PathBuf,
}

impl ConflictStore {
    /// `state_dir`（`.git/docs-plus`）の下の `conflicts/` を使う。
    pub fn new(state_dir: &Path) -> Self {
        Self {
            dir: state_dir.join("conflicts"),
        }
    }

    fn file(&self, id: i64) -> PathBuf {
        self.dir.join(format!("{id}.yml"))
    }

    /// 最後に使った id を覚えておくファイル。消した食い違いの id を使い回さないため
    fn seq_file(&self) -> PathBuf {
        self.dir.with_extension("seq")
    }

    /// フォルダの中の食い違いをすべて読む（id 順）。読めないファイルは飛ばす。
    /// `.yml` だけを読むので、書き込み途中や削除し損ねで残った一時ファイル（`.tmp`）は拾わない。
    fn all(&self) -> Result<Vec<Conflict>> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut out = Vec::new();
        for e in entries {
            let path = e?.path();
            if path.extension().and_then(|x| x.to_str()) != Some("yml") {
                continue;
            }
            if let Some(c) = read_file(&path) {
                out.push(c);
            }
        }
        out.sort_by_key(|c| c.id);
        Ok(out)
    }

    pub fn get(&self, id: i64) -> Result<Option<Conflict>> {
        Ok(read_file(&self.file(id)))
    }

    /// 書き換える（一時ファイルに書いてから置き換える）。
    ///
    /// Windows では、作ったばかりの記録をほかのプロセス（ウイルス対策ソフトなど）が少しの間
    /// 開いていて、置き換えが os error 5 になることがある。そのときは短く待ってやり直す（#63）。
    fn save(&self, c: &Conflict) -> Result<()> {
        fsutil::write_replace(&self.file(c.id), to_yaml(c)?.as_bytes())?;
        Ok(())
    }

    /// 新しく置く。同じ id が既にあれば Ok(false)。
    fn create(&self, c: &Conflict) -> Result<bool> {
        let file = self.file(c.id);
        let tmp = fsutil::temp_path(&file);
        std::fs::write(&tmp, to_yaml(c)?)?;
        // hard_link は置き先が既にあれば失敗する（途中まで書いたファイルを他のプロセスに見せない）
        let linked = fsutil::retry_if_busy(|| std::fs::hard_link(&tmp, &file));
        let _ = fsutil::retry_if_busy(|| std::fs::remove_file(&tmp));
        match linked {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    fn next_id(&self, existing: &[Conflict]) -> i64 {
        let seq = std::fs::read_to_string(self.seq_file())
            .ok()
            .and_then(|s| s.trim().parse::<i64>().ok())
            .unwrap_or(0);
        existing.iter().map(|c| c.id).max().unwrap_or(0).max(seq) + 1
    }

    fn remember_id(&self, id: i64) -> Result<()> {
        let mut f = std::fs::File::create(self.seq_file())?;
        writeln!(f, "{id}")?;
        Ok(())
    }

    /// 食い違いを記録する。同じ組の未解決のものがあれば、それを返す（聞き直し用）。
    pub fn open(&self, path_new: &str, path_old: &str, description: &str) -> Result<Conflict> {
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
        std::fs::create_dir_all(&self.dir)?;
        loop {
            let all = self.all()?;
            if let Some(c) = all.iter().rev().find(|c| {
                c.is_open()
                    && ((c.path_new == path_new && c.path_old == path_old)
                        || (c.path_new == path_old && c.path_old == path_new))
            }) {
                return Ok(c.clone().fix_status());
            }
            let c = Conflict {
                id: self.next_id(&all),
                path_new: path_new.to_string(),
                path_old: path_old.to_string(),
                description: description.trim().to_string(),
                status: "open",
                decision: None,
                note: None,
                blob_new: None,
                blob_old: None,
                created_at_ms: now_ms(),
                decided_at_ms: None,
            };
            // 別のプロセスが同じ id を先に使っていたら、取り直す
            if self.create(&c)? {
                self.remember_id(c.id)?;
                return Ok(c);
            }
        }
    }

    /// 人間の判断を記録する。判断したときのそれぞれの blob も残す（内容が変わったら判断は無効）。
    ///
    /// `drop_new` は書き込まないのでコミットに残らない。記録はここで消す。
    pub fn resolve(
        &self,
        index: &Index,
        id: i64,
        decision: Decision,
        note: Option<&str>,
    ) -> Result<Conflict> {
        let Some(mut c) = self.get(id)? else {
            return Err(Error::new(
                Code::NotFound,
                format!("食い違いが見つかりません: {id}"),
            ));
        };
        let blob = |p: &str| index.get(p).map(|d| d.blob.clone());
        c.decision = Some(decision);
        c.note = note
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_string);
        c.blob_new = blob(&c.path_new);
        c.blob_old = blob(&c.path_old);
        c.decided_at_ms = Some(now_ms());
        if decision == Decision::DropNew {
            self.remove(&[id])?;
        } else {
            self.save(&c)?;
        }
        Ok(c.fix_status())
    }

    /// 未解決（判断待ち・保留）の食い違い。
    pub fn open_conflicts(&self) -> Result<Vec<Conflict>> {
        Ok(self.all()?.into_iter().filter(Conflict::is_open).collect())
    }

    /// ローカルで「両方残す」と判断した、`path` を含む食い違い（まだコミットに入っていないもの）。
    pub fn local_keep_both(&self, path: &str) -> Result<Vec<Conflict>> {
        Ok(self
            .all()?
            .into_iter()
            .filter(|c| {
                c.decision == Some(Decision::KeepBoth) && (c.path_new == path || c.path_old == path)
            })
            .map(Conflict::fix_status)
            .collect())
    }

    /// 判断がコミットメッセージ（と判断ファイル）に残ったので、記録を消す。
    pub fn remove(&self, ids: &[i64]) -> Result<()> {
        for id in ids {
            match fsutil::retry_if_busy(|| std::fs::remove_file(self.file(*id))) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
}

fn read_file(path: &Path) -> Option<Conflict> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_saphyr::from_str::<Conflict>(&text)
        .ok()
        .map(Conflict::fix_status)
}

fn to_yaml(c: &Conflict) -> Result<String> {
    serde_saphyr::to_string(c)
        .map_err(|e| Error::internal(format!("食い違いの記録を書けません: {e}")))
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
/// リポジトリの判断ファイル（`commit` の分。自分のブランチの先頭を渡せば、まだマージされていない判断も入る）と、
/// まだコミットしていないローカルの判断の両方を見る。
pub fn keep_both_partners(
    store: &ConflictStore,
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

    for c in store.local_keep_both(path)? {
        let (partner, recorded) = if c.path_new == path {
            (c.path_old, c.blob_old)
        } else {
            (c.path_new, c.blob_new)
        };
        // 相手がまだ公開ブランチに無い（書いている途中の文書）なら、判断のときも無かったはず
        if current(&partner) == recorded {
            out.insert(partner);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 消せずに残った一時ファイル（`temp_path` の名前）は、記録として読まれず、記録の作成・消去も妨げない。
    #[test]
    fn leftover_temp_files_are_not_read_as_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConflictStore::new(dir.path());
        let c = store.open("a.md", "b.md", "手順が違う").unwrap();
        let leftover = fsutil::temp_path(&store.file(c.id));
        std::fs::copy(store.file(c.id), &leftover).unwrap();
        assert_eq!(store.open_conflicts().unwrap().len(), 1);
        store.remove(&[c.id]).unwrap();
        assert!(store.open_conflicts().unwrap().is_empty());
        assert!(leftover.exists());
        let again = store.open("a.md", "b.md", "また違う").unwrap();
        assert_eq!(store.open_conflicts().unwrap().len(), 1);
        assert_ne!(again.id, c.id);
        assert!(leftover.exists());
    }

    #[test]
    fn records_and_resolves() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConflictStore::new(dir.path());
        let idx = Index::default();
        assert!(store.open_conflicts().unwrap().is_empty());
        let c = store.open("a.md", "b.md", "手順が違う").unwrap();
        assert_eq!(c.status, "open");
        assert!(dir.path().join(format!("conflicts/{}.yml", c.id)).exists());
        // 同じ組は同じ食い違いになる（向きが逆でも）
        assert_eq!(store.open("b.md", "a.md", "再").unwrap().id, c.id);
        assert_eq!(store.open_conflicts().unwrap().len(), 1);
        assert!(store.open("a.md", "a.md", "x").is_err());
        assert!(store.open("a.md", "c.md", " ").is_err());

        // 保留は未解決のまま
        let deferred = store.resolve(&idx, c.id, Decision::Defer, None).unwrap();
        assert_eq!(deferred.status, "open");
        assert_eq!(deferred.decision, Some(Decision::Defer));
        assert_eq!(store.open_conflicts().unwrap().len(), 1);

        let done = store
            .resolve(&idx, c.id, Decision::KeepBoth, Some("OS が違う"))
            .unwrap();
        assert_eq!(done.status, "resolved");
        assert!(store.open_conflicts().unwrap().is_empty());
        assert!(done.next_step_text().contains("decisions"));
        assert_eq!(store.local_keep_both("a.md").unwrap().len(), 1);
        assert!(store.resolve(&idx, 999, Decision::KeepBoth, None).is_err());

        // コミットに残ったら消す。id は使い回さない
        store.remove(&[c.id]).unwrap();
        assert!(store.get(c.id).unwrap().is_none());
        let c2 = store.open("a.md", "b.md", "また違う").unwrap();
        assert!(c2.id > c.id);

        // drop_new は判断した時点で消える
        store.resolve(&idx, c2.id, Decision::DropNew, None).unwrap();
        assert!(store.get(c2.id).unwrap().is_none());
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
