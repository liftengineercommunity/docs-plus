//! main への push（#31 で作る）。
//!
//! このタスク（T-31-2）では、push の結果を残すファイルの読み書きだけを置く。
//! 置き場所は `.git\docs-plus\analytics-push.json`（FetchState と同じ state_dir）。
//! SQLite の形は変えない。clone ごとの状態で、コミットしない。消えても「未 push」に戻るだけ。

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// state_dir の下に置く、push の結果のファイル名。
pub const PUSH_STATE_FILE: &str = "analytics-push.json";

/// 前回までの push の結果。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PushState {
    /// 最後に push を試みた時刻（ミリ秒）。1 時間の条件はここから数える。
    #[serde(default)]
    pub last_attempt_at_ms: Option<i64>,
    /// 最後に push できた時刻（ミリ秒）。
    #[serde(default)]
    pub last_success_at_ms: Option<i64>,
    /// `ok` か `failed`。
    #[serde(default)]
    pub last_outcome: Option<String>,
    /// 失敗の理由。
    #[serde(default)]
    pub last_error: Option<String>,
    /// 最後に push したコミット。
    #[serde(default)]
    pub last_commit: Option<String>,
}

/// push の入口が返す結果。Err にはしない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    Disabled,
    Skipped,
    NotDue,
    NothingToPush,
    Pushed { commit: String, attempts: usize },
    Failed(String),
}

/// 読む。無い・壊れている・読めないときは既定値（エラーにしない）。BOM は外す。
pub fn load_push_state(state_dir: &Path) -> PushState {
    let Ok(bytes) = std::fs::read(state_dir.join(PUSH_STATE_FILE)) else {
        return PushState::default();
    };
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice(body).unwrap_or_default()
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 一時ファイルに書いてから rename で置き換える。既存のファイルがあっても上書きできる。
pub fn save_push_state(state_dir: &Path, s: &PushState) -> Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let mut json = serde_json::to_string_pretty(s)
        .map_err(|e| Error::internal(format!("push の結果を JSON にできません: {e}")))?;
    json.push('\n');
    let tmp = state_dir.join(format!(
        ".{PUSH_STATE_FILE}.{}-{}.tmp",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&tmp, json)?;
    if let Err(e) = std::fs::rename(&tmp, state_dir.join(PUSH_STATE_FILE)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PushState {
        PushState {
            last_attempt_at_ms: Some(1_700_000_000_000),
            last_success_at_ms: Some(1_699_999_000_000),
            last_outcome: Some("failed".into()),
            last_error: Some("remote: 権限がありません".into()),
            last_commit: Some("abc123".into()),
        }
    }

    #[test]
    fn 保存して読むと同値() {
        let d = tempfile::tempdir().unwrap();
        let s = sample();
        save_push_state(d.path(), &s).unwrap();
        assert_eq!(load_push_state(d.path()), s);
    }

    #[test]
    fn 無いときは既定値() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load_push_state(d.path()), PushState::default());
        assert_eq!(
            load_push_state(&d.path().join("無いフォルダ")),
            PushState::default()
        );
    }

    #[test]
    fn 壊れているときは既定値でエラーにしない() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join(PUSH_STATE_FILE);
        for bad in [&b"{ not json"[..], b"", b"42", b"null", b"\xff\xfe\x00"] {
            std::fs::write(&f, bad).unwrap();
            assert_eq!(load_push_state(d.path()), PushState::default());
        }
        // ファイルのかわりにフォルダがあっても落ちない
        std::fs::remove_file(&f).unwrap();
        std::fs::create_dir(&f).unwrap();
        assert_eq!(load_push_state(d.path()), PushState::default());
    }

    #[test]
    fn 上書き保存できて一時ファイルが残らない() {
        let d = tempfile::tempdir().unwrap();
        let mut s = sample();
        save_push_state(d.path(), &s).unwrap();
        s.last_outcome = Some("ok".into());
        s.last_error = None;
        save_push_state(d.path(), &s).unwrap();
        assert_eq!(load_push_state(d.path()), s);
        let names: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![PUSH_STATE_FILE.to_string()]);
    }

    #[test]
    fn 保存先のフォルダが無くても保存できる() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("a").join("b");
        save_push_state(&dir, &sample()).unwrap();
        assert_eq!(load_push_state(&dir), sample());
    }

    #[test]
    fn 項目が欠けていても_bom_があっても読める() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join(PUSH_STATE_FILE);
        std::fs::write(&f, "{\"last_attempt_at_ms\": 5, \"知らない項目\": 1}").unwrap();
        let s = load_push_state(d.path());
        assert_eq!(s.last_attempt_at_ms, Some(5));
        assert_eq!(s.last_outcome, None);
        std::fs::write(&f, b"\xEF\xBB\xBF{\"last_commit\":\"x\"}").unwrap();
        assert_eq!(load_push_state(d.path()).last_commit.as_deref(), Some("x"));
    }
}
