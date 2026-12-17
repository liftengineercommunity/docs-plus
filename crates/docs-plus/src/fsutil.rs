//! ファイルを置き換えるときの共通の処理。
//!
//! Windows では、置き換え先や一時ファイルを別のハンドルが削除の共有（`FILE_SHARE_DELETE`）なしで
//! 開いていると、`rename`・`remove_file` が `ERROR_ACCESS_DENIED`（os error 5）や
//! `ERROR_SHARING_VIOLATION`（os error 32）で失敗する。作ったばかりのファイルは、ほかのプロセス
//! （ウイルス対策ソフトなど）がしばらく開いていることがあるので、こうした失敗は待ってやり直す（#63）。
//!
//! テストを流している間に、置き換え先が 630 ms 以上ふさがったままのことがあった（#63 の調べ）。
//! 待つ時間の合計は 5 秒までにする。

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// 最初の待ち。すぐ解放される普通の場合に長く待たせないよう、短い値から始める（目安で、測ってはいない）。
const FIRST_DELAY: Duration = Duration::from_millis(10);
/// 倍にしていく待ちの頭打ち。長く塞がれていても 0.5 秒おきには確かめ直し、解放から再開までの
/// 遅れを 0.5 秒以内に抑える（目安で、測ってはいない）。
const MAX_DELAY: Duration = Duration::from_millis(500);
/// 待つ時間の合計の上限。
const MAX_TOTAL_WAIT: Duration = Duration::from_secs(5);

/// Windows の ERROR_SHARING_VIOLATION（`ErrorKind` には対応する種類がない）。
const ERROR_SHARING_VIOLATION: i32 = 32;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// `dest` と同じフォルダに置く、呼び出しごとに名前の違う一時ファイルのパス。
///
/// 呼び出しごとに名前を変えるのは、前の一時ファイルが消せずに残っていても（置き換え先の
/// ハードリンクのままでも）それを書き換えないため。
///
/// 一時ファイルは、消せなかったとき（Windows でほかのプロセスが 5 秒より長く開いたままのときなど）や、
/// 書き込みの途中で失敗したとき（ディスクがいっぱいなど）、書き込みと置き換えの間でプロセスが
/// 止まったときに残る。名前が毎回違うので、残ったものはそのあとも上書きも削除もされない。
/// ほかのプロセスが書いている途中の一時ファイルと区別できないため、片付けは試みない。
/// 呼び出し元は、残った一時ファイル（`.tmp`）を記録として読まないようにすること。
pub(crate) fn temp_path(dest: &Path) -> PathBuf {
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    dest.with_file_name(format!(
        ".{name}.{}-{}.tmp",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ))
}

/// 一時ファイルに書いてから `dest` を置き換える。置き換えに失敗したら一時ファイルを消す。
pub(crate) fn write_replace(dest: &Path, contents: &[u8]) -> io::Result<()> {
    let tmp = temp_path(dest);
    std::fs::write(&tmp, contents)?;
    if let Err(e) = retry_if_busy(|| std::fs::rename(&tmp, dest)) {
        let _ = retry_if_busy(|| std::fs::remove_file(&tmp));
        return Err(e);
    }
    Ok(())
}

/// `op` を実行し、ほかのハンドルが開いているための一時的な失敗なら、少し待ってやり直す。
pub(crate) fn retry_if_busy<T>(op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    retry_with(op, retry_delays(), std::thread::sleep, |e| {
        cfg!(windows) && is_busy_on_windows(e)
    })
}

/// やり直す前に待つ時間の並び（10 ms から倍にして 1 回 500 ms まで、合計 5 秒まで）。
fn retry_delays() -> impl Iterator<Item = Duration> {
    let mut next = FIRST_DELAY;
    let mut total = Duration::ZERO;
    std::iter::from_fn(move || {
        if total >= MAX_TOTAL_WAIT {
            return None;
        }
        let d = next.min(MAX_TOTAL_WAIT - total);
        total += d;
        next = (next * 2).min(MAX_DELAY);
        Some(d)
    })
}

/// Windows で、ほかのハンドルが開いているために失敗したときのエラーか。
fn is_busy_on_windows(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
}

/// `retry_if_busy` の本体。待ち方とやり直す条件を外から渡せるようにして、テストで失敗を注入する。
fn retry_with<T>(
    mut op: impl FnMut() -> io::Result<T>,
    delays: impl IntoIterator<Item = Duration>,
    mut sleep: impl FnMut(Duration),
    should_retry: impl Fn(&io::Error) -> bool,
) -> io::Result<T> {
    let mut delays = delays.into_iter();
    loop {
        match op() {
            Err(e) if should_retry(&e) => match delays.next() {
                Some(d) => sleep(d),
                None => return Err(e),
            },
            other => return other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn denied() -> io::Error {
        io::Error::from(io::ErrorKind::PermissionDenied)
    }

    #[test]
    fn retries_until_the_operation_succeeds() {
        let mut calls = 0;
        let mut slept = Vec::new();
        let r = retry_with(
            || {
                calls += 1;
                if calls < 3 { Err(denied()) } else { Ok(calls) }
            },
            retry_delays(),
            |d| slept.push(d),
            is_busy_on_windows,
        );
        assert_eq!(r.unwrap(), 3);
        assert_eq!(
            slept,
            [Duration::from_millis(10), Duration::from_millis(20)]
        );
    }

    #[test]
    fn gives_up_after_the_last_delay() {
        let mut calls = 0;
        let mut slept = Duration::ZERO;
        let r: io::Result<()> = retry_with(
            || {
                calls += 1;
                Err(denied())
            },
            retry_delays(),
            |d| slept += d,
            is_busy_on_windows,
        );
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(calls, retry_delays().count() + 1);
        assert_eq!(slept, MAX_TOTAL_WAIT);
    }

    #[test]
    fn delays_double_up_to_the_cap_and_total_five_seconds() {
        let delays: Vec<_> = retry_delays().collect();
        let ms: Vec<_> = delays.iter().map(|d| d.as_millis()).collect();
        assert_eq!(ms[..7], [10, 20, 40, 80, 160, 320, 500]);
        assert!(delays.iter().all(|d| *d <= MAX_DELAY));
        assert_eq!(delays.iter().sum::<Duration>(), MAX_TOTAL_WAIT);
    }

    #[test]
    fn other_errors_are_returned_at_once() {
        let mut calls = 0;
        let r: io::Result<()> = retry_with(
            || {
                calls += 1;
                Err(io::Error::from(io::ErrorKind::NotFound))
            },
            retry_delays(),
            |_| panic!("待たない"),
            is_busy_on_windows,
        );
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(calls, 1);
    }

    #[test]
    fn sharing_violation_counts_as_busy() {
        assert!(is_busy_on_windows(&io::Error::from_raw_os_error(
            ERROR_SHARING_VIOLATION
        )));
        assert!(is_busy_on_windows(&denied()));
        assert!(!is_busy_on_windows(&io::Error::from(
            io::ErrorKind::NotFound
        )));
    }

    #[test]
    fn temp_paths_differ_per_call_and_stay_in_the_same_folder() {
        let dest = Path::new("dir").join("1.yml");
        let a = temp_path(&dest);
        let b = temp_path(&dest);
        assert_ne!(a, b);
        assert_eq!(a.parent(), dest.parent());
        assert_eq!(a.extension().and_then(|x| x.to_str()), Some("tmp"));
    }

    /// 前の一時ファイルが置き換え先のハードリンクのまま残っていても、それを書き換えない。
    #[test]
    fn write_replace_does_not_rewrite_a_leftover_hard_linked_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("1.yml");
        std::fs::write(&dest, "old").unwrap();
        let leftover = temp_path(&dest);
        std::fs::hard_link(&dest, &leftover).unwrap();
        write_replace(&dest, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&leftover).unwrap(), "old");
    }

    #[test]
    fn write_replace_overwrites_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("1.yml");
        write_replace(&dest, b"first").unwrap();
        write_replace(&dest, b"second").unwrap();
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "second");
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["1.yml"]);
    }

    /// 置き換え先をほかのハンドルが削除の共有なしで開いていると rename は os error 5 になり、
    /// 閉じたあとのやり直しで通る（#63 の状況）。待つ間にハンドルを閉じて、順番を決めて確かめる。
    #[cfg(windows)]
    #[test]
    fn rename_blocked_by_another_handle_is_retried() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_WRITE: u32 = 2;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("1.yml");
        std::fs::write(&dest, "old").unwrap();
        let mut holder = Some(
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(&dest)
                .unwrap(),
        );
        let tmp = temp_path(&dest);
        std::fs::write(&tmp, "new").unwrap();
        let mut errors = Vec::new();
        retry_with(
            || std::fs::rename(&tmp, &dest).inspect_err(|e| errors.push(e.raw_os_error())),
            retry_delays(),
            |_| drop(holder.take()),
            is_busy_on_windows,
        )
        .unwrap();
        assert_eq!(errors, [Some(5)]);
        assert_eq!(std::fs::read_to_string(&dest).unwrap(), "new");
        assert!(!tmp.exists());
    }
}
