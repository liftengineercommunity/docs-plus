//! 検索の行動の記録の、main への push。
//!
//! push の結果を残すファイル（PushState）の読み書きと、main の自分のファイルへの push を置く。
//! 置き場所は `.git\docs-plus\analytics-push.json`（FetchState と同じ state_dir）。
//! SQLite の形は変えない。clone ごとの状態で、コミットしない。消えても「未 push」に戻るだけ。

use std::path::Path;
use std::sync::Mutex;
use std::thread::JoinHandle;

use serde::{Deserialize, Serialize};
use unicode_general_category::{GeneralCategory, get_general_category};

use crate::app::{DocsPlus, iso8601};
use crate::config::{Config, REMOTE};
use crate::error::{Code, Error, Result};
use crate::write::WriteLock;

use super::day::{day_index, day_key};
use super::log::UserLog;
use super::store::{read_local, user_file};
use super::{ANALYTICS_DIR, KEEP_DAYS, PUSH_ATTEMPTS, PUSH_INTERVAL_MS};

/// 作り直して試すのは、最初の試みから数えてこの時間より前のときだけ（根拠は `push_inner` のループ）。
const RETRY_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

/// state_dir の下に置く、push の結果のファイル名。
pub const PUSH_STATE_FILE: &str = "analytics-push.json";

/// 前回までの push の結果。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PushState {
    /// 最後に実際に送ろうとした（Pushed か Failed になった）時刻（ミリ秒）。1 時間の条件はここから数える。
    /// 「送るものが無かった」（NothingToPush）では進めない（進めると、そのあとの 1 時間に足した記録が送られない）。
    #[serde(default)]
    pub last_attempt_at_ms: Option<i64>,
    /// 最後に push できた（Pushed になった）時刻（ミリ秒）。失敗や NothingToPush では進めない。
    #[serde(default)]
    pub last_success_at_ms: Option<i64>,
    /// `ok`（push できたことがあり、そのあと失敗していない）か `failed`。一度も push できていなければ無い。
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

/// 読む。ファイルが無いときは既定値。読めない・壊れているときは Err（理由の文）。BOM は外す。
pub fn read_push_state(state_dir: &Path) -> std::result::Result<PushState, String> {
    let bytes = match std::fs::read(state_dir.join(PUSH_STATE_FILE)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(PushState::default()),
        Err(e) => return Err(format!("{PUSH_STATE_FILE} を読めません: {e}")),
    };
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice(body).map_err(|e| format!("{PUSH_STATE_FILE} が壊れています: {e}"))
}

/// 読む。無い・壊れている・読めないときは既定値（push の判断では、状態が無いのと同じに扱う）。
pub fn load_push_state(state_dir: &Path) -> PushState {
    read_push_state(state_dir).unwrap_or_default()
}

/// `fsutil::write_replace`（一時ファイルに書いてから、やり直し付きで rename）で置き換える。
/// 既存のファイルがあっても上書きできる。残った一時ファイル（`.tmp`）は `load_push_state` が
/// `PUSH_STATE_FILE` だけを読むので拾わない。
pub fn save_push_state(state_dir: &Path, s: &PushState) -> Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let mut json = serde_json::to_string_pretty(s)
        .map_err(|e| Error::internal(format!("push の結果を JSON にできません: {e}")))?;
    json.push('\n');
    crate::fsutil::write_replace(&state_dir.join(PUSH_STATE_FILE), json.as_bytes())?;
    Ok(())
}

/// URL の userinfo（`https://user:TOKEN@host` の `user:TOKEN@`）を取り除く。ほかは変えない
/// （改行や制御文字の整形はしない。ログに出す前と、保存・表示用の整形の最初に使う）。
/// 認証部分は `://` の後ろから次の `@` までで、途中に区切り（/ ? # 空白）が無いものだけ。
pub fn redact_url_credentials(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c == '/' || c == '?' || c == '#' || c.is_whitespace())
            .unwrap_or(tail.len());
        match tail[..end].rfind('@') {
            Some(at) => rest = &tail[at + 1..],
            None => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

/// last_error に保存する最大の文字数。status・docs+ status に 1 行で出せる長さの目安で、測った値ではない。
/// 分類は切ったあとの文から語を探すので、大きくすると、今は切れている後ろの行の語（`rejected`・`connection` など）でも
/// 分類するようになる。小さくしすぎると、文頭の前置きのあとに来る分類の語（`gh013`・`fetch first` など）が
/// 切れて、分類できなくなる。利用者名を直す案内は、名前の最大の長さの例でも末尾の手順まで切れずに出す
/// （案内の末尾が切れると、直したあとの記録の行き先が読めない）。
const ERROR_MAX_CHARS: usize = 400;

/// 失敗の理由を、保存・表示できる形に整える。
/// URL の userinfo（`https://user:TOKEN@host` の `user:TOKEN@`）を取り除き、改行（LF・CR）を「 / 」で 1 行にし、
/// ほかの制御文字を空白にして、`ERROR_MAX_CHARS` に切る。何度かけても同じ結果になる。
pub fn sanitize_push_error(raw: &str) -> String {
    let out = redact_url_credentials(raw);
    // リモートのフックの出力は CR や端末の制御（ESC など）をそのまま含むことがあるので、
    // CR も行の区切りとし、ほかの制御文字は空白にする（docs+ status で端末にそのまま出さない）。
    // 書式文字（Cf）は取り除く。U+202E などは見えないまま表示の向きを入れ替え、実際と違う理由に見せられる
    let lines: Vec<String> = out
        .split(['\n', '\r'])
        .map(|l| {
            l.chars()
                .filter(|&c| get_general_category(c) != GeneralCategory::Format)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>()
                .trim()
                .to_string()
        })
        .filter(|l| !l.is_empty())
        .collect();
    let one = lines.join(" / ");
    if one.chars().count() > ERROR_MAX_CHARS {
        let cut: String = one.chars().take(ERROR_MAX_CHARS).collect();
        format!("{cut}…")
    } else {
        one
    }
}

/// 分類のうち、MCP の next_step で次の手順を分けるもの。
pub const PERMISSION_CLASS: &str = "権限またはブランチ保護で拒否されています";
pub const CREDENTIAL_CLASS: &str = "資格情報が保存されていません";

/// push の失敗の理由（last_error）を、固定の分類名にする。MCP の next_step にはこれだけを書く
/// （git の生の出力を、AI への指示の中に入れないため）。
pub fn classify_push_error(error: &str) -> &'static str {
    let e = error.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| e.contains(w));
    // docs+ 自身が出す理由は、文頭の固定の文言で見分ける。利用者名やファイル名のように外から来る語が
    // 文中にあり、そこに「既定値」などが入っていても、分類がずれないようにするため
    if e.starts_with("利用者名が既定値") {
        "利用者名が既定値のままです"
    } else if e.starts_with("利用者名からファイル名を作れない") {
        "利用者名に英数字が無く、ファイル名を作れません"
    } else if e.starts_with("利用者名に ascii 以外") {
        "利用者名に ASCII 以外の文字があり、ファイル名にできません"
    } else if e.starts_with("main に大文字小文字") {
        "main のファイル名と大文字小文字が衝突しています"
    } else if e.starts_with("origin に公開ブランチ") {
        "origin に公開ブランチがありません"
    } else if e.starts_with("main の ") && has(&["読めない"]) {
        "main の自分の記録ファイルを読めないため、push していません"
    } else if has(&["取り込みも失敗しました"]) {
        "push 後の取り込み（fetch）にも失敗しました"
    } else if has(&[
        // 資格情報が保存されていない。push は対話を止めている（入力を待たない）ので、入力を求められずに失敗する。
        // 資格情報の helper が無いとき・GCM・GIT_TERMINAL_PROMPT=0 だけのときで、git の文言が違う
        "unable to get password",
        "could not read username",
        "could not read password",
        "terminal prompts disabled",
        "user interactivity has been disabled",
    ]) {
        CREDENTIAL_CLASS
    } else if !e.contains("remote:")
        && has(&[
            // 自分の側のファイルを書けない失敗。io::Error の文言（`入出力に失敗しました: Permission denied (os error 13)`）と、
            // git が .git に書けないときの文言。どれも「permission」「denied」を含むが、権限・認証ではない
            // （リモートが同じ語を出すときは `remote:` の行なので除く）
            "入出力に失敗しました",
            "os error 13",
            "insufficient permission",
            "unable to create '",
        ])
    {
        "ローカルのファイルを書けませんでした（.git・状態フォルダの書き込み権限と、別の git の実行を確かめてください）"
    } else if has(&[
        // 認証が通らない（ssh の鍵・ホストの鍵、https のトークンや保存された資格情報）。権限・ブランチ保護とは
        // 次の手順が違う（鍵や資格情報を直す）ので分ける。GitHub の権限の拒否（`Permission to o/r denied`・403）は
        // ここに入れない。ssh の認証の失敗は `Permission denied (publickey,password).` のように方式を括弧で付けるので、
        // 括弧の中の語まで見る（`Permission denied (os error 13)` のような io::Error は認証ではない）
        "permission denied (publickey",
        "permission denied (password",
        "permission denied (keyboard-interactive",
        "permission denied (gssapi",
        "authentication failed",
        "host key verification failed",
        "invalid username or password",
    ]) {
        "認証に失敗しました（鍵・資格情報を確かめてください）"
    } else if has(&["fetch first", "non-fast-forward"]) {
        // 送り直しのあいだも origin が進み続けた（ほかの人の push と重なった）。権限の問題ではない
        "ほかの人の push と重なりました"
    } else if has(&[
        "権限",
        "許可",
        "permission",
        "denied",
        "protected",
        "forbidden",
        "403",
        "gh006",
        // GitHub のルールセットの拒否。前置きの行が長く、`[remote rejected]` の行は文末に近いので、先頭の語で見分ける
        "gh013",
        "rule violation",
        "not allowed",
        "rejected",
    ]) {
        PERMISSION_CLASS
    } else if has(&[
        // docs+ が git を時間切れで止めたときの文言に入れる印。文言の言い回しが変わっても外れない
        crate::git::TIMED_OUT_MARK,
        "timed out",
        "timeout",
        "resolve host",
        "could not resolve",
        "unable to access",
        "connection",
        "network",
        "タイムアウト",
        "ネットワーク",
    ]) {
        "ネットワークまたはタイムアウトの問題です"
    } else {
        "原因は status の last_push_error を見てください"
    }
}

/// 結果を反映した PushState を返す（Pushed・NothingToPush・Failed のときだけ Some。ほかは保存しないので None）。
/// NothingToPush は「main に全部ある」ので、前の失敗を消す。状態は、push できたことがあれば ok、一度も無ければ
/// 「まだ push していない」に戻す（送ったことが無いのに ok と出すと、記録が main にあると誤読される。
/// 初めての利用者の最初の get は、記録を書く前に fetch が済むので、送るものが無く、必ずここを通る）。
/// 何も送っていないので時刻は進めない（`last_attempt_at_ms` を進めると、そのあとの 1 時間は記録を足しても
/// NotDue になり、設計の「前回の push から 1 時間」より送るのが遅れる。
/// `last_success_at_ms` を進めると、何も送っていないのに status の「最後に push できた時刻」が 1 時間ごとに進む）。
fn apply_outcome(prev: &PushState, outcome: &PushOutcome, now_ms: i64) -> Option<PushState> {
    let mut s = prev.clone();
    match outcome {
        PushOutcome::Pushed { commit, .. } => {
            s.last_attempt_at_ms = Some(now_ms);
            s.last_success_at_ms = Some(now_ms);
            s.last_outcome = Some("ok".into());
            s.last_error = None;
            s.last_commit = Some(commit.clone());
        }
        PushOutcome::NothingToPush => {
            s.last_outcome = s.last_success_at_ms.map(|_| "ok".to_string());
            s.last_error = None;
        }
        PushOutcome::Failed(msg) => {
            s.last_attempt_at_ms = Some(now_ms);
            s.last_outcome = Some("failed".into());
            s.last_error = Some(sanitize_push_error(msg));
        }
        _ => return None,
    }
    Some(s)
}

/// 読み取りの fetch（lazy fetch・画面の起動時の fetch）のあとに、別スレッドで行う push。
/// 読み取りの応答を push（最大で `PUSH_TIMEOUT` × 回数）で遅らせないため。`DocsPlus` が持ち、落とすときに終わるまで待つ
/// （CLI がすぐ終わっても、push の途中でスレッドが切られてロックのファイルが残らないように）。
#[derive(Default)]
pub struct BackgroundPush {
    handle: Mutex<Option<JoinHandle<PushOutcome>>>,
}

impl DocsPlus {
    /// push してよいか（fetch の成否・前回の送信（Pushed か Failed）から 1 時間）。してよければ None、しないなら返す結果。
    fn push_not_due(&self, fetched: bool, now_ms: i64) -> Option<PushOutcome> {
        if !fetched {
            return Some(PushOutcome::Skipped);
        }
        let Ok(dir) = self.cfg.state_dir() else {
            return Some(PushOutcome::Skipped);
        };
        let state = load_push_state(&dir);
        // 時計が戻って前回が未来になったときは、たったものとする（lazy_fetch::is_due と同じ。
        // 戻った分だけ push が止まらないように）
        if let Some(last) = state.last_attempt_at_ms
            && (0..PUSH_INTERVAL_MS).contains(&now_ms.saturating_sub(last))
        {
            return Some(PushOutcome::NotDue);
        }
        None
    }

    /// fetch のあとに呼ぶ。条件（opt-out・fetch の成否・前回の送信から 1 時間）を見て push する。
    /// 呼び出し元がロックを持っていること（ここでは取り直さない）。
    pub(crate) fn analytics_after_fetch(
        &self,
        lock: &WriteLock,
        fetched: bool,
        now_ms: i64,
    ) -> PushOutcome {
        if !self.cfg.analytics {
            return PushOutcome::Disabled;
        }
        // 保留分は push しない場合でもここで書く（ロックを持っているので）。
        if let Err(e) = self.write_pending_locked(lock, now_ms) {
            tracing::warn!("検索の行動の記録（保留分）を書けませんでした: {e}");
        }
        if let Some(o) = self.push_not_due(fetched, now_ms) {
            return o;
        }
        self.push_analytics(lock, now_ms)
    }

    /// 読み取りの fetch のあとに呼ぶ。条件（opt-out・fetch の成否・前回の送信から 1 時間）を満たせば、
    /// push を別スレッドで始めて待たずに戻る（始めたら true）。ロックはスレッドに渡し、push が終われば外れる。
    /// その間、ほかの lazy fetch はロックを取れずにスキップし、書き込み系はロックを待つ。
    /// 送るものが無い（未 push が 0 件）ときは、スレッドを始めない。始めると、書き込みのロックを push の間持ち、
    /// 記録が無い人の status にも「送信中」と出る。数えられないとき（利用者名の問題・git の失敗など）は始めて、
    /// 失敗として残す。
    /// 保留分の記録は、呼び出し元の `fetch_origin_with` が書いてあること。
    pub(crate) fn push_analytics_in_background(
        &self,
        lock: WriteLock,
        fetched: bool,
        now_ms: i64,
    ) -> bool {
        if !self.cfg.analytics || self.push_not_due(fetched, now_ms).is_some() {
            return false;
        }
        if self.count_unpushed(now_ms).is_ok_and(|n| n == 0) {
            finish_push(&self.cfg, PushOutcome::NothingToPush, now_ms);
            return false;
        }
        let Ok(mut slot) = self.background_push().handle.lock() else {
            return false;
        };
        if let Some(prev) = slot.take() {
            // 前の push がまだ動いている（ロックが古いとみなされて外された）なら、重ねて始めない
            if !prev.is_finished() {
                *slot = Some(prev);
                return false;
            }
            let _ = prev.join();
        }
        let cfg = self.cfg.clone();
        let spawned = std::thread::Builder::new()
            .name("docs-plus-analytics-push".into())
            .spawn(move || push_with_config(&cfg, &lock, now_ms));
        match spawned {
            Ok(h) => {
                *slot = Some(h);
                true
            }
            Err(e) => {
                tracing::warn!("検索の行動の記録を送るスレッドを起動できませんでした: {e}");
                false
            }
        }
    }

    /// 別スレッドの push（`push_analytics_in_background`）がまだ動いているか。待たない。
    /// 終わるのを待っている最中（入れ物のロックを持っている）なら、動いている。
    pub(crate) fn background_push_running(&self) -> bool {
        match self.background_push().handle.try_lock() {
            Ok(slot) => slot.as_ref().is_some_and(|h| !h.is_finished()),
            Err(std::sync::TryLockError::WouldBlock) => true,
            Err(std::sync::TryLockError::Poisoned(_)) => false,
        }
    }

    /// 別スレッドの push（`push_analytics_in_background`）を、終わるまで待つ。動いていなければ None。
    /// push で origin の公開ブランチが進んだら、fetch の状態の「origin の先頭」もそこにそろえる。
    /// 同時に何人が呼んでも、全員が push の終わりまで待つ（最初の人が終わりを待つ間、ほかの人は
    /// 入れ物のロックで待つ。ロックを持ったまま待つので、2 人目以降は None を返すが、そのときには終わっている）。
    pub fn wait_background_push(&self) -> Option<PushOutcome> {
        let mut slot = self.background_push().handle.lock().ok()?;
        let handle = slot.take()?;
        let outcome = handle.join().unwrap_or_else(|_| {
            // 結果は保存されていない（次の読み取りの fetch でやり直す）ので、ログにだけ残す
            let msg = "検索の行動の記録を送るスレッドが異常終了しました".to_string();
            tracing::warn!("{msg}");
            PushOutcome::Failed(msg)
        });
        drop(slot);
        if matches!(outcome, PushOutcome::Pushed { .. })
            && let Some(head) = self.cfg.git.resolve_commit(&self.cfg.origin_public_ref())
        {
            self.note_origin_head_after_push(&head);
        }
        Some(outcome)
    }

    /// push で origin の公開ブランチが `head` まで進んだあとに呼ぶ。fetch の状態に残す「origin の先頭」を
    /// `head` にする（fetch の直後に記録した値は、push の前の先頭のため）。
    pub(crate) fn note_origin_head_after_push(&self, head: &str) {
        if let Err(e) = self.with_conn(|c| crate::state::update_origin_head(c, head)) {
            tracing::warn!("fetch の状態を更新できませんでした: {e}");
        }
    }

    /// ローカルの記録を main の `.docs-plus/analytics/<利用者>.json` に push する。
    /// 呼び出し元がロックを持っていること。Pushed・NothingToPush・Failed のときだけ PushState を保存する。
    pub(crate) fn push_analytics(&self, lock: &WriteLock, now_ms: i64) -> PushOutcome {
        if let Err(e) = self.write_pending_locked(lock, now_ms) {
            return finish_push(&self.cfg, PushOutcome::Failed(e.to_string()), now_ms);
        }
        push_with_config(&self.cfg, lock, now_ms)
    }
}

/// `push_analytics` の本体（保留分の書き込みを除く）。`DocsPlus` を持たない別スレッドからも呼べるよう、
/// 設定だけを受け取る。呼び出し元がロックを持っていること。
fn push_with_config(cfg: &Config, lock: &WriteLock, now_ms: i64) -> PushOutcome {
    let outcome = match push_inner(cfg, lock, now_ms) {
        Ok(o) => o,
        Err(e) => PushOutcome::Failed(e.to_string()),
    };
    finish_push(cfg, outcome, now_ms)
}

/// 失敗の理由から URL の資格情報を伏せ、ログに出し、Pushed・NothingToPush・Failed なら PushState を保存して返す。
fn finish_push(cfg: &Config, outcome: PushOutcome, now_ms: i64) -> PushOutcome {
    // push・fetch の失敗の文言には、URL の資格情報が入りうる（git やリモートのフックの出力）。
    // ログにも `.git` の下のファイルにも残さない
    let outcome = match outcome {
        PushOutcome::Failed(msg) => PushOutcome::Failed(redact_url_credentials(&msg)),
        other => other,
    };
    if let PushOutcome::Failed(msg) = &outcome {
        tracing::warn!("検索の行動の記録を main に push できませんでした: {msg}");
    }
    if let Ok(dir) = cfg.state_dir() {
        let prev = load_push_state(&dir);
        // 変わらないとき（送るものが無いのが続くとき）は書かない
        if let Some(next) = apply_outcome(&prev, &outcome, now_ms)
            && next != prev
            && let Err(e) = save_push_state(&dir, &next)
        {
            tracing::warn!("push の結果を保存できませんでした: {e}");
        }
    }
    outcome
}

/// 新しい名前を選ぶ指示に添える一文。利用者名がそのまま main のファイル名になるので、別の人と同じ名前に直すと、
/// 重複の検出も引き継ぎも無いまま、その人のファイルへ記録が混ざる。名前を一意にするのは利用者に任せる運用のため、
/// 検出はせず、案内で言う
const UNIQUE_NAME_HINT: &str =
    "ほかのメンバーと重ならない名前にしてください（重なると記録が混ざります）。";

/// 利用者名を直す案内に添える。ローカルの記録は今の利用者名のファイルしか読まないので、
/// 直す前の記録は、直したあとの名前では送られない。ファイルを新しい名前へ移さないのは、
/// 新しい名前が同じ人のものとは限らず（大文字小文字の衝突の相手は別の人のことがある）、移すと別の人の記録と混ざるため
fn old_name_records_note(user: &str) -> String {
    format!(
        "名前を変える前の記録は、ローカルの docs-plus-analytics ブランチの {} に残りますが、新しい名前では読まれず、送られません",
        user_file(user)
    )
}

/// 利用者名のせいで、記録を main に push しない理由（push できる名前なら None）。
/// push と、status の未 push の数え方（`count_unpushed`）が同じ名前の扱いになるよう、ここだけに置く
/// （push しない名前の main のファイルは、別の人のものか、書かれていないので、比べても意味が無い）。
pub(super) fn user_push_refusal(user: &str) -> Option<String> {
    // 名前が決まらない人（unknown・エスケープで空）は共有のファイルに書かない（同じファイルに混ざるため）。
    // 理由は分けて出す（日本語だけの名前は既定値ではない）。文頭は固定の文言にし、利用者名は後ろに置く
    // （status で理由を分類するときに文頭で見分けられ、名前に何が入っていても分類がずれないように）
    if user == "unknown" {
        return Some(format!(
            "利用者名が既定値（\"unknown\"）のため、main には push しません（名前を設定していない人どうしで記録が混ざるため）。\
             config.local.toml の [user] name か git の user.name を設定してください。{UNIQUE_NAME_HINT}{}",
            old_name_records_note(user)
        ));
    }
    if crate::write::escape_ref_part(user).is_empty() {
        return Some(format!(
            "利用者名からファイル名を作れない（英数字が無く、空になる）ため、main には push しません\
             （こうした名前の人どうしで記録が混ざるため）。利用者名: {user:?}。\
             config.local.toml の [user] name に英数字の名前（GitHub のアカウント名など）を設定してください。{UNIQUE_NAME_HINT}{}",
            old_name_records_note(user)
        ));
    }
    // ファイル名にするときに ASCII 以外の文字（日本語など）は落ちるので、`山田 taro` と `佐藤 taro` が
    // どちらも `taro.json` になり、別の人の記録が 1 人分として混ざる。落ちる文字がある名前では送らない
    if !user.is_ascii() {
        return Some(format!(
            "利用者名に ASCII 以外の文字（日本語など）があり、ファイル名にすると落ちてほかの人と同じ名前になりうるため、\
             main には push しません（別の人の記録が混ざらないように）。利用者名: {user:?}。\
             config.local.toml の [user] name に英数字の名前（GitHub のアカウント名など）を設定してください。{UNIQUE_NAME_HINT}{}",
            old_name_records_note(user)
        ));
    }
    None
}

/// origin の公開ブランチの先頭と、そこにある自分の記録ファイル。
pub(super) struct MainOwnLog {
    /// 読んだ時点の origin の公開ブランチの先頭。
    pub base: String,
    /// 自分の記録ファイルのパス（リポジトリのルートから）。
    pub file: String,
    /// ファイルに書く利用者名。
    pub slug: String,
    /// 自分のファイルの blob。ファイルが無ければ None。
    pub oid: Option<String>,
    /// 自分のファイルの中身。ファイルが無ければ空。
    pub log: UserLog,
}

/// origin の公開ブランチにある自分の記録ファイルを読む。push と、status の未 push の件数が同じ読み方になるよう、
/// ここだけに置く。ファイルが本当に無いときだけ空の記録にする（git の失敗や壊れたファイルを「無い」にすると、
/// push が main の記録を上書きし、status が全部未 push と出す）。失敗は、そのまま利用者に出せる理由の文にする。
pub(super) fn read_main_own_log(cfg: &Config) -> Result<MainOwnLog> {
    let git = &cfg.git;
    let slug = crate::write::user_slug(&cfg.user);
    let file = format!("{ANALYTICS_DIR}/{}", user_file(&cfg.user));
    let Some(base) = git.resolve_commit(&cfg.origin_public_ref()) else {
        return Err(Error::new(
            Code::Git,
            format!("origin に公開ブランチ {} がありません", cfg.public_branch),
        ));
    };
    let entries = git.ls_tree(&base, ANALYTICS_DIR)?;
    // 大文字小文字だけ違う別のファイルがあれば、Windows で並べて持てないので push しない
    let prefix = format!("{ANALYTICS_DIR}/");
    let file_lower = file.to_lowercase();
    if let Some(other) = entries.iter().find(|e| {
        e.path != file && e.path.to_lowercase() == file_lower && e.path.starts_with(&prefix)
    }) {
        return Err(Error::new(
            Code::Git,
            format!(
                "main に大文字小文字だけ違う記録ファイル（{}）があるため、push しません（{file} と並べると Windows で衝突します）。\
                 同じ人なら利用者名（user）の大文字小文字を main にあるファイルの名前にそろえ、\
                 別の人なら利用者名を別の名前に変えてください（そろえると別の人の記録と混ざります）。{}",
                other.path,
                old_name_records_note(&cfg.user)
            ),
        ));
    }
    let oid = entries
        .iter()
        .find(|e| e.path == file && e.is_file())
        .map(|e| e.oid.clone());
    let log = match &oid {
        None => UserLog::new(&slug),
        Some(oid) => {
            let blobs = git.read_blobs(std::slice::from_ref(oid))?;
            let Some(bytes) = blobs.get(oid) else {
                return Err(Error::new(
                    Code::Git,
                    format!(
                        "main の {file} の中身（{oid}）を読めないため push しません。上書きしません。\
                         記録はローカルに残っており、次の fetch のあとで送り直します"
                    ),
                ));
            };
            UserLog::parse(bytes).map_err(|e| {
                Error::new(
                    Code::Git,
                    format!(
                        "main の {file} を読めないため push しません（{e}）。上書きしません。直してから再実行してください"
                    ),
                )
            })?
        }
    };
    Ok(MainOwnLog {
        base,
        file,
        slug,
        oid,
        log,
    })
}

fn push_inner(cfg: &Config, _lock: &WriteLock, now_ms: i64) -> Result<PushOutcome> {
    let git = &cfg.git;
    let user = &cfg.user;
    if let Some(reason) = user_push_refusal(user) {
        return Ok(PushOutcome::Failed(reason));
    }
    let today = day_index(now_ms);
    let mut local = match read_local(git, user) {
        Ok(l) => l.log,
        Err(e) => return Ok(PushOutcome::Failed(e.to_string())),
    };
    local.prune(today, KEEP_DAYS);
    let public = &cfg.public_branch;
    let origin_ref = cfg.origin_public_ref();
    let state_dir = cfg.state_dir()?;
    let mut last_error = String::new();

    let started = std::time::Instant::now();
    for attempt in 1..=PUSH_ATTEMPTS {
        // 2 回目以降は、始めて 60 秒以内のときだけ。push と取り込みはそれぞれ最大 60 秒かかるので、
        // 区切らないと 3 回で書き込みのロックを 5 分より長く持ち、別の docs+ にロックが古いとみなされて消される
        if attempt > 1 && started.elapsed() >= RETRY_WINDOW {
            break;
        }
        // 1. origin/main の自分のファイル（本当に無いときだけ空。壊れていれば上書きしない）
        let MainOwnLog {
            base,
            file,
            slug,
            oid: main_oid,
            log: mut merged,
        } = read_main_own_log(cfg)?;
        // 2. 古い日を落としてから和集合をとる（足されるものが無ければ送るものは無い。
        //    90 日より古い日だけがローカルに残っていても、updated_at だけのコミットは作らない）
        merged.prune(today, KEEP_DAYS);
        if !merged.union_with(&local) {
            return Ok(PushOutcome::NothingToPush);
        }
        merged.user = slug.clone();
        merged.updated_at = Some(iso8601(now_ms));
        // 3. blob → 自分のファイルだけ差し替えたツリー → コミット（親は origin/main）
        let blob = git.hash_object(merged.to_json().as_bytes(), true)?;
        if main_oid.as_deref() == Some(blob.as_str()) {
            return Ok(PushOutcome::NothingToPush);
        }
        let tmp_index = state_dir.join(format!(
            "analytics-index-{}-{}",
            std::process::id(),
            crate::state::now_ms()
        ));
        let tree = git.tree_with_file(&base, &file, &blob, &tmp_index)?;
        let message = format!("analytics: {slug} の記録を更新 ({})", day_key(today));
        let commit = git.commit_tree(&tree, &[&base], &message, false)?;
        // 4. push。拒否されたら、origin/main が進んでいたときだけ作り直す
        match git.push(REMOTE, &format!("{commit}:refs/heads/{public}")) {
            Ok(()) => {
                return Ok(PushOutcome::Pushed {
                    commit,
                    attempts: attempt,
                });
            }
            Err(e) => {
                // 時間切れのときは、やり直さない（やり直しても同じ理由で止まり、ロックを持つ時間が
                // 60 秒ずつ増えて、ロックが古いとみなされる 5 分に近づくため）。次の機会に送り直す
                let timed_out = crate::git::is_timeout(&e);
                last_error = e.message;
                if timed_out || attempt == PUSH_ATTEMPTS {
                    break;
                }
                if let Err(fe) = git.fetch_branch(REMOTE, public) {
                    return Ok(PushOutcome::Failed(format!(
                        "push に失敗し（{last_error}）、取り込みも失敗しました（{}）。記録はローカルに残っており、次回に送り直します",
                        fe.message
                    )));
                }
                if git.resolve_commit(&origin_ref).as_deref() == Some(base.as_str()) {
                    break;
                }
            }
        }
    }
    Ok(PushOutcome::Failed(format!(
        "main への push に失敗しました: {last_error}。記録はローカルに残っており、次回に送り直します"
    )))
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
    fn redacts_url_credentials() {
        let e = redact_url_credentials(
            "fatal: unable to access 'https://user:ghp_SECRET@github.com/o/r.git/': denied",
        );
        assert_eq!(
            e,
            "fatal: unable to access 'https://github.com/o/r.git/': denied"
        );
        // トークンだけのとき、複数あるとき、@ を含むパスワード
        assert_eq!(
            redact_url_credentials("a https://TOKEN@h.com/x b http://u:p@h2.com/y"),
            "a https://h.com/x b http://h2.com/y"
        );
        assert_eq!(
            redact_url_credentials("https://u:p@ss@h.com"),
            "https://h.com"
        );
        // 認証の無い URL・@ がパスにあるものは変えない。改行などはそのまま（整形はしない）
        assert_eq!(
            redact_url_credentials("https://h.com/a@b"),
            "https://h.com/a@b"
        );
        assert_eq!(
            redact_url_credentials("x\nremote: https://u:p@h/r\n"),
            "x\nremote: https://h/r\n"
        );
    }

    #[test]
    fn save_then_load_roundtrips() {
        let d = tempfile::tempdir().unwrap();
        let s = sample();
        save_push_state(d.path(), &s).unwrap();
        assert_eq!(load_push_state(d.path()), s);
    }

    #[test]
    fn missing_file_is_default() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(load_push_state(d.path()), PushState::default());
        assert_eq!(
            load_push_state(&d.path().join("無いフォルダ")),
            PushState::default()
        );
    }

    #[test]
    fn corrupt_file_is_default_without_error() {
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
    fn overwrite_leaves_no_temp_file() {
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
    fn saves_even_without_parent_dir() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("a").join("b");
        save_push_state(&dir, &sample()).unwrap();
        assert_eq!(load_push_state(&dir), sample());
    }

    #[test]
    fn failure_reason_strips_url_credentials() {
        let e = sanitize_push_error(
            "fatal: unable to access 'https://user:ghp_SECRET@github.com/o/r.git/': denied",
        );
        assert!(!e.contains("ghp_SECRET") && !e.contains("user:"), "{e}");
        assert!(e.contains("https://github.com/o/r.git/"), "{e}");
        // トークンだけのとき、複数あるとき
        let e = sanitize_push_error("a https://TOKEN@h.com/x b http://u:p@h2.com/y");
        assert_eq!(e, "a https://h.com/x b http://h2.com/y");
        // 認証の無い URL・@ がパスにあるものは変えない
        let e = sanitize_push_error("https://h.com/a@b");
        assert_eq!(e, "https://h.com/a@b");
    }

    #[test]
    fn failure_reason_is_one_line_and_truncated() {
        assert_eq!(
            sanitize_push_error("remote: a\r\nremote: b\n\n  c  \n"),
            "remote: a / remote: b / c"
        );
        let long = "あ".repeat(1000);
        let e = sanitize_push_error(&long);
        assert_eq!(e.chars().count(), ERROR_MAX_CHARS + 1);
        assert!(e.ends_with('…'));
        // 何度かけても同じ
        assert_eq!(sanitize_push_error(&e), e);
    }

    #[test]
    fn failure_reason_has_no_cr_or_terminal_controls() {
        // リモートの pre-receive フックの出力は、CR と ESC がそのまま stderr に来る
        let raw = "remote: a        \rremote: b\u{1b}[31mred\u{1b}[0m        \nTo ../origin.git\n\t! [remote rejected]";
        let e = sanitize_push_error(raw);
        assert!(!e.chars().any(char::is_control), "{e:?}");
        assert_eq!(
            e,
            "remote: a / remote: b [31mred [0m / To ../origin.git / ! [remote rejected]"
        );
        assert_eq!(sanitize_push_error(&e), e);
    }

    #[test]
    fn failure_reason_has_no_bidi_format_chars() {
        // 向きを変える文字（U+202A〜202E・2066〜2069・200E・200F）は取り除かれ、日本語と全角の記号は残る
        let bidi = "\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2066}\u{2067}\u{2068}\u{2069}\u{200E}\u{200F}";
        let e = sanitize_push_error(&format!("拒否{bidi}されました（権限）：ＮＧ！"));
        assert_eq!(e, "拒否されました（権限）：ＮＧ！");
        for c in bidi.chars() {
            assert_eq!(
                sanitize_push_error(&format!("a{c}b")),
                "ab",
                "{:x}",
                c as u32
            );
        }
        assert_eq!(sanitize_push_error(&e), e);
    }

    #[test]
    fn failed_reason_is_sanitized_before_saving() {
        let s = apply_outcome(
            &PushState::default(),
            &PushOutcome::Failed("x https://u:TOKEN@h.com/r\nremote: ng".into()),
            5,
        )
        .unwrap();
        assert_eq!(
            s.last_error.as_deref(),
            Some("x https://h.com/r / remote: ng")
        );
    }

    #[test]
    fn failure_classification() {
        let c = classify_push_error;
        assert!(c("remote: error: GH006: Protected branch update failed").contains("権限"));
        assert!(c("push は許可されていません").contains("権限"));
        // 認証の失敗（資格情報・鍵が通らない）は、権限・ブランチ保護とは別の分類（次の手順が違う）
        const AUTH: &str = "認証に失敗しました（鍵・資格情報を確かめてください）";
        for e in [
            "git@github.com: Permission denied (publickey).",
            "fatal: Authentication failed for 'https://github.com/o/r.git/'",
            "Host key verification failed.",
            "git@github.com: Permission denied (publickey).\n認証で対話が必要だった可能性があります（docs+ は push のときに入力を待たず、すぐ失敗させます）。ssh なら鍵を ssh-agent に登録し（ssh-add）、",
            "remote: Invalid username or password.",
        ] {
            assert_eq!(c(e), AUTH, "{e}");
        }
        // ローカルの書き込みの失敗（io::Error・git が .git に書けない）は、認証でも権限・ブランチ保護でもない
        // （直す場所が違う: 鍵や管理者への依頼ではなく、自分の .git の権限）
        const LOCAL: &str = "ローカルのファイルを書けませんでした（.git・状態フォルダの書き込み権限と、別の git の実行を確かめてください）";
        for e in [
            "入出力に失敗しました: Permission denied (os error 13)",
            // Windows では OS の言語で出る（日本語の環境では os error 5）
            "入出力に失敗しました: アクセスが拒否されました。 (os error 5)",
            "error: insufficient permission for adding an object to repository database .git/objects",
            "fatal: Unable to create 'C:/r/.git/refs/heads/docs-plus-analytics.lock': Permission denied",
            "main への push に失敗しました: error: insufficient permission for adding an object to repository database .git/objects\nfatal: failed to write commit object",
        ] {
            assert_eq!(c(e), LOCAL, "{e}");
        }
        // リモートが出す同じ語は、ローカルではなく権限（remote: の行）
        assert!(
            c("remote: error: insufficient permission for adding an object to repository database ./objects")
                .contains("権限")
        );
        // ssh の認証の失敗は、どの方式でも認証
        for e in [
            "user@host: Permission denied (publickey,password).",
            "user@host: Permission denied (keyboard-interactive).",
        ] {
            assert_eq!(c(e), AUTH, "{e}");
        }
        // 認証の文言が混ざっても、GitHub の権限の拒否（403・ブランチ保護）は権限のまま
        assert!(c("remote: Permission to o/r.git denied to u. fatal: unable to access: The requested URL returned error: 403").contains("権限"));
        assert_eq!(
            c("利用者名が既定値（\"unknown\"）のため、main には push しません"),
            "利用者名が既定値のままです"
        );
        // 日本語だけの名前は既定値ではない。名前に分類の語が入っていても、文頭で見分ける
        for name in ["山田太郎", "既定値", "予約名", "大文字小文字"] {
            assert_eq!(
                c(&format!(
                    "利用者名からファイル名を作れない（英数字が無く、空になる）ため、main には push しません（こうした名前の人どうしで記録が混ざるため）。利用者名: {name:?}。"
                )),
                "利用者名に英数字が無く、ファイル名を作れません",
                "{name}"
            );
        }
        // 資格情報が保存されていない（対話を止めているので入力を求められない）。git が実際に出す文言
        let no_helper = sanitize_push_error(
            "main への push に失敗しました: git push に失敗しました: fatal: unable to get password from user\n。記録はローカルに残っており、次回に送り直します",
        );
        let gcm = sanitize_push_error(
            "main への push に失敗しました: git push に失敗しました: fatal: Cannot prompt because user interactivity has been disabled.\nfatal: unable to get password from user\n。記録はローカルに残っており、次回に送り直します",
        );
        let terminal =
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled";
        for e in [no_helper.as_str(), gcm.as_str(), terminal] {
            assert_eq!(c(e), CREDENTIAL_CLASS, "{e}");
        }
        assert!(c("main に大文字小文字だけ違う記録ファイル").contains("大文字小文字"));
        // push_inner が自分で出す理由は、どれも「不明」に落ちない
        for (reason, want) in [
            (
                "利用者名に ASCII 以外の文字（日本語など）があり、ファイル名にすると落ちてほかの人と同じ名前になりうるため、main には push しません。利用者名: \"山田 taro\"。",
                "ASCII 以外",
            ),
            (
                "main に大文字小文字だけ違う記録ファイル（.docs-plus/analytics/Taro.json）があるため、push しません",
                "大文字小文字",
            ),
            ("origin に公開ブランチ main がありません", "公開ブランチ"),
            (
                "main の .docs-plus/analytics/t.json の中身（abc）を読めないため push しません。",
                "読めない",
            ),
            (
                "main の .docs-plus/analytics/t.json を読めないため push しません（x）。",
                "読めない",
            ),
            (
                "push に失敗し（x）、取り込みも失敗しました（y）。記録はローカルに残っており、次回に送り直します",
                "取り込み",
            ),
        ] {
            let got = c(reason);
            assert!(got.contains(want), "{reason}: {got}");
            assert!(!got.contains("last_push_error"), "{reason}: {got}");
        }
        assert_eq!(
            c("Connection timed out"),
            "ネットワークまたはタイムアウトの問題です"
        );
        assert!(c("Could not resolve host: github.com").contains("ネットワーク"));
        assert!(c("なぞのエラー").contains("last_push_error"));
        // 送り直しの回数を使い切った競合は、権限ではなく「重なった」
        let race = sanitize_push_error(
            "main への push に失敗しました: To ../origin.git\n ! [rejected]        abc -> main (fetch first)\nerror: failed to push some refs to '../origin.git'\nhint: Updates were rejected because the remote contains work that you do not have locally.",
        );
        assert!(c(&race).contains("重なりました"), "{}", c(&race));
        assert!(c("! [rejected] abc -> main (non-fast-forward)").contains("重なりました"));
        // フックやブランチ保護での拒否は、これまでどおり権限
        assert!(c("! [remote rejected] abc -> main (pre-receive hook declined)").contains("権限"));
        // GitHub のルールセット（GH013）の拒否は、前置きの行が長く `[remote rejected]` の行が後ろにあるので、
        // 先頭の行だけで権限と分かること
        assert!(
            c("main への push に失敗しました: remote: error: GH013: Repository rule violations found for refs/heads/main.")
                .contains("権限")
        );
        let ruleset = sanitize_push_error(
            "main への push に失敗しました: remote: error: GH013: Repository rule violations found for refs/heads/main.        \n\
             remote: Review all repository rules at https://github.com/liftengineercommunity/docs-plus/rules?ref=refs%2Fheads%2Fmain        \n\
             remote:        \n\
             remote: - Changes must be made through a pull request.        \n\
             remote:        \n\
             To https://github.com/liftengineercommunity/docs-plus.git\n \
             ! [remote rejected] abc -> main (push declined due to repository rule violations)\n\
             error: failed to push some refs to 'https://github.com/liftengineercommunity/docs-plus.git'",
        );
        assert!(c(&ruleset).contains("権限"), "{}", c(&ruleset));
        // 分類名に元の文言は入らない
        assert!(!c("secret-token-xyz").contains("secret"));
    }

    #[test]
    fn reads_with_missing_fields_and_bom() {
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

#[cfg(test)]
mod push_tests {
    use super::*;
    use crate::analytics::{Actor, Event};
    use crate::config::Overrides;
    use crate::git::testutil::{TestRepo, git};

    pub(super) const NOW: i64 = 1_796_990_400_000; // 2026-12-11T12:00:00Z
    const FILE: &str = ".docs-plus/analytics/Test-User.json";

    pub(super) fn repo() -> TestRepo {
        let repo = TestRepo::new();
        repo.commit_files(
            &[
                (
                    "documents/ops/release.md",
                    "---\ntitle: リリース\n---\n本文\n",
                ),
                ("documents/ops/oncall.md", "---\ntitle: 当番\n---\n本文\n"),
            ],
            "docs",
        );
        repo
    }

    pub(super) fn open(repo: &TestRepo) -> DocsPlus {
        DocsPlus::open(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap()
    }

    pub(super) fn lock(dp: &DocsPlus) -> WriteLock {
        WriteLock::acquire(&dp.cfg.state_dir().unwrap()).unwrap()
    }

    pub(super) fn open_event(path: &str) -> Event {
        Event::Open { path: path.into() }
    }

    pub(super) fn record(dp: &DocsPlus, events: Vec<Event>, now: i64) {
        let out = dp.record_events(Actor::Human, events, now);
        assert!(
            matches!(out, super::super::recorder::RecordOutcome::Written(_)),
            "{out:?}"
        );
    }

    fn origin_show(repo: &TestRepo, path: &str) -> String {
        git(&repo.origin, &["show", &format!("main:{path}")])
    }

    fn origin_head(repo: &TestRepo) -> String {
        git(&repo.origin, &["rev-parse", "main"])
    }

    fn changed_files(repo: &TestRepo, from: &str, to: &str) -> Vec<String> {
        git(&repo.origin, &["diff", "--name-only", from, to])
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn only_own_file_goes_to_main() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let before = origin_head(&repo);
        let l = lock(&dp);
        let out = dp.push_analytics(&l, NOW);
        let PushOutcome::Pushed { commit, attempts } = out else {
            panic!("{out:?}");
        };
        assert_eq!(attempts, 1);
        let after = origin_head(&repo);
        assert_eq!(after, commit);
        assert_eq!(changed_files(&repo, &before, &after), vec![FILE]);
        let log = UserLog::parse(origin_show(&repo, FILE).as_bytes()).unwrap();
        assert_eq!(log.user, "Test-User");
        assert!(
            log.days
                .values()
                .any(|d| d.human.open.contains("ops/release.md"))
        );
        // push 後に origin/main の追跡が進む。ローカルの記録も残る
        assert_eq!(git(&repo.clone, &["rev-parse", "origin/main"]), after);
        assert!(
            read_local(&dp.cfg.git, "Test User")
                .unwrap()
                .log
                .days
                .values()
                .any(|d| d.human.open.contains("ops/release.md"))
        );
        // 作業ツリーは変わらない
        assert_eq!(git(&repo.clone, &["status", "--porcelain"]), "");
    }

    #[test]
    fn push_succeeds_after_being_raced() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let alice = "{\n  \"schema\": 1,\n  \"user\": \"alice\",\n  \"days\": {}\n}\n";
        repo.push_from_other(&[(".docs-plus/analytics/alice.json", alice)], "alice");
        let l = lock(&dp);
        let out = dp.push_analytics(&l, NOW);
        assert!(
            matches!(out, PushOutcome::Pushed { attempts: 2, .. }),
            "{out:?}"
        );
        assert_eq!(
            origin_show(&repo, ".docs-plus/analytics/alice.json"),
            alice.trim()
        );
        let log = UserLog::parse(origin_show(&repo, FILE).as_bytes()).unwrap();
        assert!(
            log.days
                .values()
                .any(|d| d.human.open.contains("ops/release.md"))
        );
    }

    #[test]
    fn second_push_has_nothing_to_send() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let l = lock(&dp);
        assert!(matches!(
            dp.push_analytics(&l, NOW),
            PushOutcome::Pushed { .. }
        ));
        let head = origin_head(&repo);
        assert_eq!(
            dp.push_analytics(&l, NOW + 1000),
            PushOutcome::NothingToPush
        );
        assert_eq!(origin_head(&repo), head);
    }

    #[test]
    fn unions_own_log_from_other_machine_keeping_search_open() {
        let repo = repo();
        let dp = open(&repo);
        let day = day_key(day_index(NOW));
        let mut other = UserLog::new("Test-User");
        other.add(&day, Actor::Ai, &open_event("ops/oncall.md"));
        other.add(
            &day,
            Actor::Ai,
            &Event::SearchOpen {
                query: "エラー 決済".into(),
                path: "ops/oncall.md".into(),
            },
        );
        repo.push_from_other(&[(FILE, &other.to_json())], "別のマシン");
        git(&repo.clone, &["fetch", "-q", "origin"]);
        record(
            &dp,
            vec![
                open_event("ops/release.md"),
                Event::SearchOpen {
                    query: "デプロイ".into(),
                    path: "ops/release.md".into(),
                },
            ],
            NOW,
        );
        let l = lock(&dp);
        assert!(matches!(
            dp.push_analytics(&l, NOW),
            PushOutcome::Pushed { .. }
        ));
        let log = UserLog::parse(origin_show(&repo, FILE).as_bytes()).unwrap();
        let d = &log.days[&day];
        assert!(d.ai.open.contains("ops/oncall.md"));
        assert!(d.ai.search_open["エラー 決済"].contains("ops/oncall.md"));
        assert!(d.human.open.contains("ops/release.md"));
        assert!(d.human.search_open["デプロイ"].contains("ops/release.md"));
    }

    #[test]
    fn does_not_overwrite_corrupt_own_file_on_main() {
        let repo = repo();
        let dp = open(&repo);
        repo.push_from_other(&[(FILE, "{ broken")], "壊れた");
        git(&repo.clone, &["fetch", "-q", "origin"]);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let head = origin_head(&repo);
        let l = lock(&dp);
        let out = dp.push_analytics(&l, NOW);
        assert!(
            matches!(out, PushOutcome::Failed(ref m) if m.contains(FILE)),
            "{out:?}"
        );
        assert_eq!(origin_head(&repo), head);
        assert_eq!(origin_show(&repo, FILE), "{ broken");
    }

    const DAY_MS: i64 = 86_400_000;

    #[test]
    fn old_local_days_do_not_add_commits() {
        let repo = repo();
        let dp = open(&repo);
        // 1. main に何も無く、ローカルが 90 日より古い日だけ
        record(&dp, vec![open_event("ops/oncall.md")], NOW - 100 * DAY_MS);
        let head = origin_head(&repo);
        let l = lock(&dp);
        assert_eq!(dp.push_analytics(&l, NOW), PushOutcome::NothingToPush);
        assert_eq!(origin_head(&repo), head);
        drop(l);
        // 2. 新しい記録を push したあと、古い日が増えても main は動かない
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let l = lock(&dp);
        assert!(matches!(
            dp.push_analytics(&l, NOW),
            PushOutcome::Pushed { .. }
        ));
        let head = origin_head(&repo);
        let json = origin_show(&repo, FILE);
        assert!(!json.contains("ops/oncall.md"), "古い日は main に入らない");
        drop(l);
        record(&dp, vec![open_event("ops/release.md")], NOW - 120 * DAY_MS);
        let l = lock(&dp);
        assert_eq!(
            dp.push_analytics(&l, NOW + 2 * 3_600_000),
            PushOutcome::NothingToPush
        );
        assert_eq!(origin_head(&repo), head);
        assert_eq!(origin_show(&repo, FILE), json);
    }

    #[test]
    fn skips_push_when_case_only_different_log_on_main() {
        let repo = repo();
        let dp = open(&repo);
        repo.push_from_other(
            &[(
                ".docs-plus/analytics/test-user.json",
                "{\"schema\":1,\"user\":\"test-user\",\"days\":{}}\n",
            )],
            "小文字",
        );
        git(&repo.clone, &["fetch", "-q", "origin"]);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let head = origin_head(&repo);
        let l = lock(&dp);
        let out = dp.push_analytics(&l, NOW);
        assert!(
            matches!(out, PushOutcome::Failed(ref m)
                if m.contains("大文字小文字") && m.contains("test-user.json")
                    && m.contains("同じ人なら") && m.contains("別の人なら")
                    && m.ends_with("名前を変える前の記録は、ローカルの docs-plus-analytics ブランチの Test-User.json に残りますが、新しい名前では読まれず、送られません")),
            "{out:?}"
        );
        assert_eq!(origin_head(&repo), head);
        let saved = load_push_state(&dp.cfg.state_dir().unwrap());
        assert_eq!(saved.last_outcome.as_deref(), Some("failed"));
    }

    #[test]
    fn does_not_overwrite_when_reading_main_file_fails() {
        let repo = repo();
        let dp = open(&repo);
        repo.push_from_other(
            &[(
                FILE,
                "{\"schema\":1,\"user\":\"Test-User\",\"days\":{\"2026-12-01\":{\"human\":{\"open\":[\"ops/oncall.md\"]}}}}\n",
            )],
            "別のマシン",
        );
        git(&repo.clone, &["fetch", "-q", "origin"]);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let head = origin_head(&repo);
        let base = git(&repo.clone, &["rev-parse", "origin/main"]);
        crate::analytics::store::tests::break_tree(&repo, &base);
        let l = lock(&dp);
        let out = dp.push_analytics(&l, NOW);
        assert!(matches!(out, PushOutcome::Failed(_)), "{out:?}");
        assert_eq!(origin_head(&repo), head);
        assert!(origin_show(&repo, FILE).contains("ops/oncall.md"));
    }

    /// `name` で push を試み、push されずに Failed が保存されたことを確かめて理由を返す。
    fn skipped_push_reason(name: &str) -> String {
        let repo = repo();
        git(&repo.clone, &["config", "user.name", name]);
        let dp = open(&repo);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let head = origin_head(&repo);
        let l = lock(&dp);
        let PushOutcome::Failed(reason) = dp.push_analytics(&l, NOW) else {
            panic!("{name}: Failed ではない");
        };
        assert_eq!(origin_head(&repo), head, "{name}");
        let saved = load_push_state(&dp.cfg.state_dir().unwrap());
        assert_eq!(saved.last_outcome.as_deref(), Some("failed"), "{name}");
        // status に出る保存された理由は、長さの上限で切れておらず、末尾の案内まで読める
        assert_eq!(saved.last_error.as_deref(), Some(reason.as_str()), "{name}");
        reason
    }

    #[test]
    fn skips_push_for_default_user_name() {
        let m = skipped_push_reason("unknown");
        assert!(m.starts_with("利用者名が既定値"), "{m}");
        assert!(m.contains("\"unknown\""), "{m}");
        assert_eq!(
            m,
            "利用者名が既定値（\"unknown\"）のため、main には push しません（名前を設定していない人どうしで記録が混ざるため）。\
             config.local.toml の [user] name か git の user.name を設定してください。\
             ほかのメンバーと重ならない名前にしてください（重なると記録が混ざります）。\
             名前を変える前の記録は、ローカルの docs-plus-analytics ブランチの unknown.json に残りますが、新しい名前では読まれず、送られません"
        );
    }

    #[test]
    fn skips_push_for_name_without_file_name_chars() {
        // 日本語だけ・記号だけの名前は既定値ではない。ファイル名が作れないことを理由にする
        for name in ["山田太郎", "寺", "...", "！？"] {
            let m = skipped_push_reason(name);
            assert!(m.starts_with("利用者名からファイル名を作れない"), "{m}");
            assert!(!m.contains("既定値"), "{m}");
            assert!(m.contains(&format!("{name:?}")), "{m}");
            assert!(
                m.contains("英数字の名前（GitHub のアカウント名など）を設定してください。ほかのメンバーと重ならない名前にしてください（重なると記録が混ざります）。名前を変える前の記録は、"),
                "{m}"
            );
            assert!(m.ends_with("新しい名前では読まれず、送られません"), "{m}");
            assert_eq!(m.lines().count(), 1, "{m}");
        }
    }

    /// 利用者名がファイル名で、同じ名前の人とは 1 つのファイルを共有する。名前を重複させないのは運用（案内）に任せる
    #[test]
    fn same_name_as_another_member_shares_one_file_on_main() {
        let repo = repo();
        let bob = "{\n  \"schema\": 1,\n  \"user\": \"taro\",\n  \"days\": {\n    \"2026-12-10\": { \"human\": { \"open\": [\"bob.md\"] } }\n  }\n}\n";
        repo.push_from_other(&[(".docs-plus/analytics/taro.json", bob)], "bob");
        git(&repo.clone, &["config", "user.name", "taro"]);
        let dp = open(&repo);
        record(&dp, vec![open_event("mine.md")], NOW);
        let l = lock(&dp);
        assert!(
            matches!(dp.push_analytics(&l, NOW), PushOutcome::Pushed { .. }),
            "taro"
        );
        let shared = origin_show(&repo, ".docs-plus/analytics/taro.json");
        assert!(shared.contains("bob.md"), "{shared}");
        assert!(shared.contains("mine.md"), "{shared}");
    }

    #[test]
    fn skips_push_for_name_with_non_ascii_chars() {
        // ASCII 以外の文字はファイル名で落ちるので、`山田 taro` と `佐藤 taro` が同じ `taro.json` になる。送らない
        for name in ["山田 taro", "佐藤 taro", "Taro Yamada (山田)", "tarō"] {
            let m = skipped_push_reason(name);
            assert!(m.starts_with("利用者名に ASCII 以外の文字"), "{m}");
            assert!(m.contains(&format!("{name:?}")), "{m}");
        }
        // 文の全体（次の手順まで出ること）
        assert_eq!(
            skipped_push_reason("山田 taro"),
            "利用者名に ASCII 以外の文字（日本語など）があり、ファイル名にすると落ちてほかの人と同じ名前になりうるため、\
             main には push しません（別の人の記録が混ざらないように）。利用者名: \"山田 taro\"。\
             config.local.toml の [user] name に英数字の名前（GitHub のアカウント名など）を設定してください。\
             ほかのメンバーと重ならない名前にしてください（重なると記録が混ざります）。\
             名前を変える前の記録は、ローカルの docs-plus-analytics ブランチの taro.json に残りますが、新しい名前では読まれず、送られません"
        );
        // ASCII だけの名前は、これまでどおり送る
        let repo = repo();
        git(&repo.clone, &["config", "user.name", "taro"]);
        let dp = open(&repo);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let l = lock(&dp);
        assert!(
            matches!(dp.push_analytics(&l, NOW), PushOutcome::Pushed { .. }),
            "taro"
        );
        assert!(origin_show(&repo, ".docs-plus/analytics/taro.json").contains("ops/release.md"));
    }

    #[test]
    fn saved_push_error_hides_url_credentials() {
        // 失敗の理由は `.git` の下に保存する。URL の資格情報は伏せてから残す
        let repo = repo();
        let dp = open(&repo);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        repo.reject_pushes("see https://bot:ghp_SECRET@example.com/r.git");
        let l = lock(&dp);
        let out = dp.push_analytics(&l, NOW);
        assert!(
            matches!(&out, PushOutcome::Failed(m) if !m.contains("ghp_SECRET")),
            "{out:?}"
        );
        let saved = load_push_state(&dp.cfg.state_dir().unwrap());
        let e = saved.last_error.unwrap();
        assert!(e.contains("https://example.com/r.git"), "{e}");
        assert!(!e.contains("ghp_SECRET"), "{e}");
        assert!(!e.contains("bot:"), "{e}");
        let file =
            std::fs::read_to_string(dp.cfg.state_dir().unwrap().join(PUSH_STATE_FILE)).unwrap();
        assert!(!file.contains("ghp_SECRET"), "{file}");
    }

    /// warn 以上のログを集める（このスレッドで `f` を動かしている間だけ）。
    fn capture_warnings(f: impl FnOnce()) -> String {
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Buf(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Buf {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        // tracing-core は Dispatch が 1 つしか無いと、ほかのスレッド（並列のテスト）が初めて通した
        // ログの呼び出し元を、そのスレッドの既定（購読者なし）だけで判定して「出さない」と覚えてしまい、
        // ここでも拾えなくなる。2 つ目の Dispatch を生かしておき、登録済みの全部で判定させる
        let _second = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
        let buf = Buf(Arc::new(Mutex::new(Vec::new())));
        let writer = buf.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .finish();
        tracing::subscriber::with_default(subscriber, f);
        String::from_utf8_lossy(&buf.0.lock().unwrap()).into_owned()
    }

    #[test]
    fn push_failure_logs_hide_url_credentials() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        // リモートのフックの出力は、そのまま push の失敗の文言に入る
        repo.reject_pushes("see https://bot:ghp_SECRET@example.com/r.git");
        let l = lock(&dp);
        let logs = capture_warnings(|| {
            dp.fetch_origin_with(&l, NOW, true).unwrap();
        });
        assert!(logs.contains("main に push できませんでした"), "{logs}");
        assert!(logs.contains("https://example.com/r.git"), "{logs}");
        assert!(!logs.contains("ghp_SECRET"), "{logs}");
        assert!(!logs.contains("bot:"), "{logs}");
    }

    #[test]
    fn pushes_windows_reserved_user_names_with_underscore_file_name() {
        // `con.json` などが main に入ると Windows の clone で main を取り出せなくなるので、
        // 予約名の利用者は `_` を足したファイル名（#66）で push する
        for (name, file) in [
            ("con", "con_.json"),
            ("Aux.Team", "Aux_.Team.json"),
            ("com1", "com1_.json"),
            ("NUL", "NUL_.json"),
            // `com0` も文書のパスと同じく予約名として避ける（#99）
            ("com0", "com0_.json"),
        ] {
            let repo = repo();
            git(&repo.clone, &["config", "user.name", name]);
            let dp = open(&repo);
            record(&dp, vec![open_event("ops/release.md")], NOW);
            let l = lock(&dp);
            let out = dp.push_analytics(&l, NOW);
            assert!(matches!(out, PushOutcome::Pushed { .. }), "{name}: {out:?}");
            git(
                &repo.origin,
                &[
                    "cat-file",
                    "-e",
                    &format!("main:.docs-plus/analytics/{file}"),
                ],
            );
            let tree = git(
                &repo.origin,
                &["ls-tree", "--name-only", "main:.docs-plus/analytics"],
            );
            assert_eq!(tree.trim(), file, "{name}");
        }
    }

    #[test]
    fn permission_denied_fails_and_keeps_local_log() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        repo.reject_pushes("push は許可されていません");
        let l = lock(&dp);
        let out = dp.push_analytics(&l, NOW);
        assert!(
            matches!(out, PushOutcome::Failed(ref m) if m.contains("許可されていません")),
            "{out:?}"
        );
        assert!(
            !read_local(&dp.cfg.git, "Test User")
                .unwrap()
                .log
                .days
                .is_empty()
        );
    }

    #[test]
    fn saves_state_on_pushed_nothing_to_push_and_failed() {
        let repo = repo();
        let dp = open(&repo);
        let dir = dp.cfg.state_dir().unwrap();
        let l = lock(&dp);
        assert_eq!(dp.push_analytics(&l, NOW), PushOutcome::NothingToPush);
        // 一度も push できていないので、NothingToPush でも ok にはならない（まだ push していない）。時刻も進めない
        let s = load_push_state(&dir);
        assert_eq!(s.last_outcome, None);
        assert_eq!(s.last_attempt_at_ms, None);
        assert_eq!(s.last_success_at_ms, None);
        assert_eq!(s.last_commit, None);
        drop(l);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let l = lock(&dp);
        let PushOutcome::Pushed { commit, .. } = dp.push_analytics(&l, NOW + 5) else {
            panic!()
        };
        let s = load_push_state(&dir);
        assert_eq!(s.last_attempt_at_ms, Some(NOW + 5));
        assert_eq!(s.last_success_at_ms, Some(NOW + 5));
        assert_eq!(s.last_outcome.as_deref(), Some("ok"));
        assert_eq!(s.last_commit.as_deref(), Some(commit.as_str()));
    }

    #[test]
    fn push_timeout_reason_is_classified_as_network() {
        // git を時間切れで止めたときの、実際のエラーの文言
        let repo = repo();
        repo.set_pre_push_hook("#!/bin/sh\nsleep 20\n");
        let e = crate::git::Git::discover(&repo.clone)
            .unwrap()
            .push_with_timeout(
                REMOTE,
                "HEAD:refs/heads/slow",
                std::time::Duration::from_millis(800),
            )
            .unwrap_err();
        assert!(crate::git::is_timeout(&e), "{}", e.message);
        let saved = sanitize_push_error(&format!(
            "main への push に失敗しました: {}。記録はローカルに残っており、次回に送り直します",
            e.message
        ));
        assert_eq!(
            classify_push_error(&saved),
            "ネットワークまたはタイムアウトの問題です"
        );
    }

    /// push が実際に保存する失敗の理由（切り詰めた例文ではなく）を分類する。
    fn saved_failure_class(name: &str, setup: impl Fn(&TestRepo)) -> &'static str {
        let repo = repo();
        git(&repo.clone, &["config", "user.name", name]);
        setup(&repo);
        let dp = open(&repo);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let l = lock(&dp);
        let out = dp.push_analytics(&l, NOW);
        assert!(matches!(out, PushOutcome::Failed(_)), "{name}: {out:?}");
        let saved = load_push_state(&dp.cfg.state_dir().unwrap());
        classify_push_error(saved.last_error.as_deref().unwrap_or(""))
    }

    #[test]
    fn real_failure_reasons_are_classified_by_their_cause() {
        let none = |_: &TestRepo| {};
        assert_eq!(
            saved_failure_class("unknown", none),
            "利用者名が既定値のままです"
        );
        assert_eq!(
            saved_failure_class("山田太郎", none),
            "利用者名に英数字が無く、ファイル名を作れません"
        );
        let case_collision = |repo: &TestRepo| {
            repo.push_from_other(
                &[(
                    ".docs-plus/analytics/test-user.json",
                    "{\"schema\":1,\"user\":\"test-user\",\"days\":{}}\n",
                )],
                "小文字",
            );
            git(&repo.clone, &["fetch", "-q", "origin"]);
        };
        assert_eq!(
            saved_failure_class("Test User", case_collision),
            "main のファイル名と大文字小文字が衝突しています"
        );
        let denied = |repo: &TestRepo| repo.reject_pushes("push は許可されていません");
        assert_eq!(
            saved_failure_class("Test User", denied),
            "権限またはブランチ保護で拒否されています"
        );
    }
}

#[cfg(test)]
mod after_fetch_tests {
    use super::push_tests::*;
    use super::*;

    const HOUR: i64 = PUSH_INTERVAL_MS;

    #[test]
    fn pushes_on_hourly_condition() {
        let repo = repo();
        let dp = open(&repo);
        let dir = dp.cfg.state_dir().unwrap();
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let l = lock(&dp);
        // 1 回目は push
        assert!(matches!(
            dp.analytics_after_fetch(&l, true, NOW),
            PushOutcome::Pushed { .. }
        ));
        // 30 分後は NotDue（新しい記録があっても送らない）
        drop(l);
        record(&dp, vec![open_event("ops/oncall.md")], NOW + HOUR / 2);
        let l = lock(&dp);
        assert_eq!(
            dp.analytics_after_fetch(&l, true, NOW + HOUR / 2),
            PushOutcome::NotDue
        );
        // ちょうど 1 時間後は送る
        assert!(matches!(
            dp.analytics_after_fetch(&l, true, NOW + HOUR),
            PushOutcome::Pushed { .. }
        ));
        // 61 分後に新しい記録が無ければ NothingToPush。状態は ok のままで、時刻は進まない
        let before = load_push_state(&dir);
        let t = NOW + 2 * HOUR + 60_000;
        assert_eq!(
            dp.analytics_after_fetch(&l, true, t),
            PushOutcome::NothingToPush
        );
        assert_eq!(load_push_state(&dir), before);
        assert_eq!(before.last_attempt_at_ms, Some(NOW + HOUR));
        assert_eq!(before.last_success_at_ms, Some(NOW + HOUR));
        // 1 時間の判定は、前回の送信（Pushed）から数える。NothingToPush からは数えない
        assert_eq!(
            dp.analytics_after_fetch(&l, true, t + HOUR - 1),
            PushOutcome::NothingToPush
        );
        assert_eq!(load_push_state(&dir), before);
    }

    #[test]
    fn record_added_after_nothing_to_push_is_sent_without_waiting() {
        let repo = repo();
        let dp = open(&repo);
        let dir = dp.cfg.state_dir().unwrap();
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let l = lock(&dp);
        assert!(matches!(
            dp.analytics_after_fetch(&l, true, NOW),
            PushOutcome::Pushed { .. }
        ));
        // 1 時間 + 1 分後: 新しい記録が無いので NothingToPush（時刻は進めない）
        let t = NOW + HOUR + 60_000;
        assert_eq!(
            dp.analytics_after_fetch(&l, true, t),
            PushOutcome::NothingToPush
        );
        let s = load_push_state(&dir);
        assert_eq!(s.last_attempt_at_ms, Some(NOW));
        assert_eq!(s.last_success_at_ms, Some(NOW));
        // その 1 分後に記録を足して fetch: 前回の Pushed から 1 時間以上たっているので、待たずに送る
        drop(l);
        record(&dp, vec![open_event("ops/oncall.md")], t + 60_000);
        let l = lock(&dp);
        assert!(matches!(
            dp.analytics_after_fetch(&l, true, t + 60_000),
            PushOutcome::Pushed { .. }
        ));
        let s = load_push_state(&dir);
        assert_eq!(s.last_attempt_at_ms, Some(t + 60_000));
        assert_eq!(s.last_success_at_ms, Some(t + 60_000));
    }

    #[test]
    fn nothing_to_push_clears_failure_but_not_timestamps() {
        let repo = repo();
        let dp = open(&repo);
        let dir = dp.cfg.state_dir().unwrap();
        record(&dp, vec![open_event("ops/release.md")], NOW);
        repo.reject_pushes("権限がありません");
        let l = lock(&dp);
        assert!(matches!(
            dp.analytics_after_fetch(&l, true, NOW),
            PushOutcome::Failed(_)
        ));
        // 権限が戻り、記録が 90 日を過ぎて送るものが無くなると、失敗は消える。一度も push できていないので
        // ok ではなく「まだ push していない」に戻り、時刻は失敗のときのまま
        std::fs::remove_file(repo.origin.join("hooks").join("pre-receive")).unwrap();
        let later = NOW + 100 * 86_400_000;
        assert_eq!(
            dp.analytics_after_fetch(&l, true, later),
            PushOutcome::NothingToPush
        );
        let s = load_push_state(&dir);
        assert_eq!(s.last_outcome, None);
        assert_eq!(s.last_error, None);
        assert_eq!(s.last_attempt_at_ms, Some(NOW));
        assert_eq!(s.last_success_at_ms, None);
    }

    #[test]
    fn nothing_to_push_after_failure_keeps_ok_and_the_earlier_success_time() {
        let repo = repo();
        let dp = open(&repo);
        let dir = dp.cfg.state_dir().unwrap();
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let l = lock(&dp);
        assert!(matches!(
            dp.analytics_after_fetch(&l, true, NOW),
            PushOutcome::Pushed { .. }
        ));
        drop(l);
        record(&dp, vec![open_event("ops/oncall.md")], NOW + HOUR);
        repo.reject_pushes("権限がありません");
        let l = lock(&dp);
        assert!(matches!(
            dp.analytics_after_fetch(&l, true, NOW + HOUR),
            PushOutcome::Failed(_)
        ));
        assert_eq!(
            load_push_state(&dir).last_outcome.as_deref(),
            Some("failed")
        );
        std::fs::remove_file(repo.origin.join("hooks").join("pre-receive")).unwrap();
        let later = NOW + 100 * 86_400_000;
        assert_eq!(
            dp.analytics_after_fetch(&l, true, later),
            PushOutcome::NothingToPush
        );
        // 前に push できているので ok に戻り、最後に push できた時刻はそのときのまま
        let s = load_push_state(&dir);
        assert_eq!(s.last_outcome.as_deref(), Some("ok"));
        assert_eq!(s.last_error, None);
        assert_eq!(s.last_attempt_at_ms, Some(NOW + HOUR));
        assert_eq!(s.last_success_at_ms, Some(NOW));
    }

    #[test]
    fn failure_is_kept_and_sent_after_permission_restored() {
        let repo = repo();
        let dp = open(&repo);
        let dir = dp.cfg.state_dir().unwrap();
        record(&dp, vec![open_event("ops/release.md")], NOW);
        repo.reject_pushes("権限がありません");
        let l = lock(&dp);
        let out = dp.analytics_after_fetch(&l, true, NOW);
        assert!(
            matches!(out, PushOutcome::Failed(ref m) if m.contains("権限がありません")),
            "{out:?}"
        );
        let s = load_push_state(&dir);
        assert_eq!(s.last_outcome.as_deref(), Some("failed"));
        assert!(
            s.last_error
                .as_deref()
                .unwrap()
                .contains("権限がありません")
        );
        assert_eq!(s.last_attempt_at_ms, Some(NOW));
        assert_eq!(s.last_success_at_ms, None);
        // 失敗でも 1 時間は NotDue（前回の試みから数える）
        assert_eq!(
            dp.analytics_after_fetch(&l, true, NOW + HOUR - 1),
            PushOutcome::NotDue
        );
        // ローカルの記録は残っている
        assert!(
            !super::read_local(&dp.cfg.git, "Test User")
                .unwrap()
                .log
                .days
                .is_empty()
        );
        // 権限が戻って 1 時間たてば送られる
        std::fs::remove_file(repo.origin.join("hooks").join("pre-receive")).unwrap();
        assert!(matches!(
            dp.analytics_after_fetch(&l, true, NOW + HOUR),
            PushOutcome::Pushed { .. }
        ));
        let s = load_push_state(&dir);
        assert_eq!(s.last_outcome.as_deref(), Some("ok"));
        assert_eq!(s.last_error, None);
        assert_eq!(s.last_success_at_ms, Some(NOW + HOUR));
    }

    #[test]
    fn clock_moved_back_does_not_stop_push() {
        // 前回の試みが未来の時刻（時計が進んでいた後に直された）でも、1 時間待たずに送る
        let repo = repo();
        let dp = open(&repo);
        let dir = dp.cfg.state_dir().unwrap();
        save_push_state(
            &dir,
            &PushState {
                last_attempt_at_ms: Some(NOW + 24 * HOUR),
                ..Default::default()
            },
        )
        .unwrap();
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let l = lock(&dp);
        assert!(matches!(
            dp.analytics_after_fetch(&l, true, NOW),
            PushOutcome::Pushed { .. }
        ));
        assert_eq!(load_push_state(&dir).last_attempt_at_ms, Some(NOW));
    }

    #[test]
    fn fetch_failure_is_skipped_and_keeps_state() {
        let repo = repo();
        let dp = open(&repo);
        record(&dp, vec![open_event("ops/release.md")], NOW);
        let l = lock(&dp);
        assert_eq!(
            dp.analytics_after_fetch(&l, false, NOW),
            PushOutcome::Skipped
        );
        assert_eq!(
            load_push_state(&dp.cfg.state_dir().unwrap()),
            PushState::default()
        );
    }

    #[test]
    fn opt_out_is_disabled() {
        let repo = repo();
        let mut dp = open(&repo);
        dp.cfg.analytics = false;
        let l = lock(&dp);
        assert_eq!(
            dp.analytics_after_fetch(&l, true, NOW),
            PushOutcome::Disabled
        );
    }

    #[test]
    fn pending_is_written_even_if_fetch_fails() {
        let repo = repo();
        let dp = open(&repo);
        let l = lock(&dp);
        // ロックを持っている間の記録は保留になる
        let out = dp.record_events(
            crate::analytics::Actor::Human,
            vec![open_event("ops/release.md")],
            NOW,
        );
        assert_eq!(out, crate::analytics::recorder::RecordOutcome::Deferred);
        assert_eq!(
            dp.analytics_after_fetch(&l, false, NOW),
            PushOutcome::Skipped
        );
        assert!(
            !super::read_local(&dp.cfg.git, "Test User")
                .unwrap()
                .log
                .days
                .is_empty()
        );
    }
}

#[cfg(test)]
mod fetch_origin_tests {
    use super::push_tests::*;
    use super::*;
    use crate::docs::GetParams;
    use crate::git::testutil::git;

    fn get_release(dp: &DocsPlus, now: i64) {
        let p = GetParams {
            paths: vec!["ops/release.md".to_string()],
            ..Default::default()
        };
        let (r, _) = dp.get(&p).unwrap();
        let out = dp.record_get(crate::analytics::Actor::Human, &p, &r, now);
        assert!(
            matches!(out, crate::analytics::recorder::RecordOutcome::Written(_)),
            "{out:?}"
        );
    }

    #[test]
    fn own_log_reaches_main_along_with_fetch() {
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, NOW);
        repo.push_from_other(
            &[(".docs-plus/analytics/alice.json", "{\"schema\":1}\n")],
            "alice",
        );
        let docs_before = git(&repo.origin, &["rev-parse", "main:documents"]);
        let alice_before = git(
            &repo.origin,
            &["rev-parse", "main:.docs-plus/analytics/alice.json"],
        );
        let l = lock(&dp);
        // 時刻を固定して呼ぶ（前回の試みが無いので push される）
        let (err, origin) = dp.fetch_origin_with(&l, NOW, true).unwrap();
        assert_eq!(err, None);
        assert_eq!(
            origin.as_deref(),
            Some(git(&repo.origin, &["rev-parse", "main"]).as_str())
        );
        let json = git(
            &repo.origin,
            &["show", "main:.docs-plus/analytics/Test-User.json"],
        );
        let log = UserLog::parse(json.as_bytes()).unwrap();
        assert!(
            log.days
                .values()
                .any(|d| d.human.open.contains("ops/release.md"))
        );
        // ほかの人のファイルと文書フォルダは変わらない
        assert_eq!(
            git(&repo.origin, &["rev-parse", "main:documents"]),
            docs_before
        );
        assert_eq!(
            git(
                &repo.origin,
                &["rev-parse", "main:.docs-plus/analytics/alice.json"]
            ),
            alice_before
        );
        assert_eq!(
            load_push_state(&dp.cfg.state_dir().unwrap())
                .last_outcome
                .as_deref(),
            Some("ok")
        );
    }

    #[test]
    fn sync_pushes_without_double_locking() {
        let repo = repo();
        let dp = open(&repo);
        // sync は実時刻で push するので、記録も実時刻にする（90 日の窓から外れない）
        get_release(&dp, crate::state::now_ms());
        let before = git(&repo.origin, &["rev-parse", "main"]);
        let r = dp.sync(false).unwrap();
        // push で origin の main が 1 コミット（記録だけ）進み、sync はローカルの main をそこまで進める
        assert_eq!(r.status, "synced");
        assert_ne!(git(&repo.origin, &["rev-parse", "main"]), before);
        git(
            &repo.origin,
            &["cat-file", "-e", "main:.docs-plus/analytics/Test-User.json"],
        );
        // push した分は取り込み済みなので、sync の結果もずれない
        assert_eq!(r.to, git(&repo.origin, &["rev-parse", "main"]));
        assert_eq!(git(&repo.clone, &["rev-parse", "main"]), r.to);
    }

    #[test]
    fn sync_dry_run_does_not_push_to_main() {
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, crate::state::now_ms());
        let before = git(&repo.origin, &["rev-parse", "main"]);
        // get の lazy fetch の push（送るものは無かった）の結果は残っている。dry-run はそれを変えない
        let state_before = load_push_state(&dp.cfg.state_dir().unwrap());
        let r = dp.sync(true).unwrap();
        assert_eq!(git(&repo.origin, &["rev-parse", "main"]), before);
        assert_eq!(r.to, before);
        assert_eq!(load_push_state(&dp.cfg.state_dir().unwrap()), state_before);
        assert_eq!(state_before.last_attempt_at_ms, None);
        // 記録はローカルに残っていて、あとで通常の fetch のときに送られる
        assert!(
            !read_local(&dp.cfg.git, "Test User")
                .unwrap()
                .log
                .days
                .is_empty()
        );
    }

    /// 最後の fetch を 10 分前にして、次の lazy fetch が走るようにする。
    fn make_lazy_fetch_due(dp: &DocsPlus) {
        let old = crate::state::now_ms() - 10 * 60_000;
        dp.with_conn(|c| {
            c.execute(
                "UPDATE fetch_state SET finished_at_ms = ?1, last_success_at_ms = ?1",
                [old],
            )?;
            Ok(())
        })
        .unwrap();
    }

    /// fetch の状態に記録した origin の先頭。
    fn recorded_origin_head(dp: &DocsPlus) -> Option<String> {
        dp.with_conn(|c| {
            Ok(c.query_row(
                "SELECT last_origin_head_oid FROM fetch_state WHERE singleton = 1",
                [],
                |r| r.get(0),
            )?)
        })
        .unwrap()
    }

    /// clone の pre-push フックで、push を `secs` 秒遅らせる。
    fn slow_down_push(repo: &crate::git::testutil::TestRepo, secs: u32) {
        repo.set_pre_push_hook(&format!("#!/bin/sh\nsleep {secs}\n"));
    }

    fn own_log_on_main(repo: &crate::git::testutil::TestRepo) -> bool {
        let json = git(
            &repo.origin,
            &["show", "main:.docs-plus/analytics/Test-User.json"],
        );
        UserLog::parse(json.as_bytes())
            .unwrap()
            .days
            .values()
            .any(|d| d.human.open.contains("ops/release.md"))
    }

    #[test]
    fn lazy_fetch_pushes_to_main() {
        // lazy fetch のついでに、記録が main に入る
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, crate::state::now_ms());
        make_lazy_fetch_due(&dp);
        let before = git(&repo.origin, &["rev-parse", "main"]);
        assert!(matches!(
            dp.lazy_fetch().unwrap(),
            crate::lazy_fetch::LazyFetch::Fetched
        ));
        assert!(matches!(
            dp.wait_background_push(),
            Some(PushOutcome::Pushed { .. })
        ));
        let after = git(&repo.origin, &["rev-parse", "main"]);
        assert_ne!(after, before);
        assert!(own_log_on_main(&repo));
        assert_eq!(
            load_push_state(&dp.cfg.state_dir().unwrap())
                .last_outcome
                .as_deref(),
            Some("ok")
        );
        // fetch の状態の origin の先頭も、push の後の先頭になる
        assert_eq!(recorded_origin_head(&dp).as_deref(), Some(after.as_str()));
        // 1 時間たつまでは、次の lazy fetch で送らない
        make_lazy_fetch_due(&dp);
        dp.lazy_fetch().unwrap();
        assert_eq!(dp.wait_background_push(), None);
    }

    #[test]
    fn lazy_fetch_with_nothing_to_send_starts_no_push_and_keeps_the_state() {
        let repo = repo();
        let dp = open(&repo);
        let dir = dp.cfg.state_dir().unwrap();
        let now = crate::state::now_ms();
        record(&dp, vec![open_event("ops/release.md")], now);
        let l = lock(&dp);
        assert!(matches!(
            dp.push_analytics(&l, now - PUSH_INTERVAL_MS - 5 * 60_000),
            PushOutcome::Pushed { .. }
        ));
        drop(l);
        let before = load_push_state(&dir);
        make_lazy_fetch_due(&dp);
        assert_eq!(
            dp.lazy_fetch().unwrap(),
            crate::lazy_fetch::LazyFetch::Fetched
        );
        assert_eq!(dp.wait_background_push(), None);
        assert!(WriteLock::try_acquire(&dir).unwrap().is_some());
        assert_eq!(load_push_state(&dir), before);
    }

    #[test]
    fn lazy_fetch_with_nothing_to_send_clears_an_old_failure() {
        let repo = repo();
        let dp = open(&repo);
        let dir = dp.cfg.state_dir().unwrap();
        let now = crate::state::now_ms();
        record(&dp, vec![open_event("ops/release.md")], now);
        let l = lock(&dp);
        assert!(matches!(
            dp.push_analytics(&l, now - 3 * PUSH_INTERVAL_MS),
            PushOutcome::Pushed { .. }
        ));
        drop(l);
        // 送れなかった記録は、その間に別の経路で main に入った（送るものが無い）
        let mut failed = load_push_state(&dir);
        failed.last_attempt_at_ms = Some(now - 2 * PUSH_INTERVAL_MS);
        failed.last_outcome = Some("failed".into());
        failed.last_error = Some("権限がありません".into());
        save_push_state(&dir, &failed).unwrap();
        make_lazy_fetch_due(&dp);
        dp.lazy_fetch().unwrap();
        assert_eq!(dp.wait_background_push(), None);
        let s = load_push_state(&dir);
        assert_eq!(s.last_outcome.as_deref(), Some("ok"));
        assert_eq!(s.last_error, None);
        assert_eq!(s.last_attempt_at_ms, failed.last_attempt_at_ms);
        assert_eq!(s.last_success_at_ms, failed.last_success_at_ms);
    }

    #[test]
    fn lazy_fetch_still_records_the_failure_of_a_user_that_cannot_push() {
        // 記録が無くても、利用者名の問題は status で分かるように、1 時間ごとに失敗を残す
        let repo = repo();
        git(&repo.clone, &["config", "user.name", "unknown"]);
        let dp = open(&repo);
        make_lazy_fetch_due(&dp);
        dp.lazy_fetch().unwrap();
        let Some(PushOutcome::Failed(reason)) = dp.wait_background_push() else {
            panic!("Failed ではない");
        };
        assert!(reason.starts_with("利用者名が既定値"), "{reason}");
    }

    #[test]
    fn startup_fetch_pushes_to_main() {
        // DocsPlus::fetch（画面の起動時に呼ぶ）でも送る
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, crate::state::now_ms());
        let before = git(&repo.origin, &["rev-parse", "main"]);
        dp.fetch().unwrap();
        assert!(matches!(
            dp.wait_background_push(),
            Some(PushOutcome::Pushed { .. })
        ));
        assert_ne!(git(&repo.origin, &["rev-parse", "main"]), before);
        assert!(own_log_on_main(&repo));
    }

    #[test]
    fn read_fetch_does_not_wait_for_push() {
        // 読み取りの応答を push で遅らせない。push は別スレッドで行い、ロックもそこで持つ
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, crate::state::now_ms());
        make_lazy_fetch_due(&dp);
        // push は 4 秒かかる。読み取りがそれを待てば 3 秒の上限を超える
        slow_down_push(&repo, 4);
        let start = std::time::Instant::now();
        dp.lazy_fetch().unwrap();
        assert!(
            start.elapsed() < std::time::Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );
        // push の間は、ほかの読み取りの lazy fetch がロックを取れずにスキップする（待たない）
        make_lazy_fetch_due(&dp);
        assert_eq!(
            dp.lazy_fetch().unwrap(),
            crate::lazy_fetch::LazyFetch::Locked
        );
        assert!(
            start.elapsed() < std::time::Duration::from_secs(3),
            "{:?}",
            start.elapsed()
        );
        assert!(matches!(
            dp.wait_background_push(),
            Some(PushOutcome::Pushed { .. })
        ));
        assert!(start.elapsed() >= std::time::Duration::from_secs(4));
        assert!(!dp.cfg.state_dir().unwrap().join("write.lock").exists());
    }

    #[test]
    fn dropping_docs_plus_waits_for_background_push() {
        // CLI はすぐ終わる。DocsPlus を落とすときに push を待つので、ロックのファイルが残らず、結果も保存される
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, crate::state::now_ms());
        make_lazy_fetch_due(&dp);
        slow_down_push(&repo, 2);
        let state_dir = dp.cfg.state_dir().unwrap();
        dp.lazy_fetch().unwrap();
        assert!(state_dir.join("write.lock").exists());
        drop(dp);
        assert!(!state_dir.join("write.lock").exists());
        assert!(own_log_on_main(&repo));
        assert_eq!(
            load_push_state(&state_dir).last_outcome.as_deref(),
            Some("ok")
        );
    }

    #[test]
    fn write_paths_wait_for_background_push() {
        // 別スレッドの push がロックを持っていても、書き込み系（ここでは sync）は push が終わるのを待ってから
        // ロックを取る（ロックの待ち時間 10 秒より push が長くても失敗しないように）
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, crate::state::now_ms());
        make_lazy_fetch_due(&dp);
        slow_down_push(&repo, 2);
        dp.lazy_fetch().unwrap();
        dp.sync(true).unwrap();
        // sync が待って回収したので、もう待つものは無い
        assert_eq!(dp.wait_background_push(), None);
        assert!(own_log_on_main(&repo));
    }

    #[test]
    fn every_concurrent_waiter_waits_for_the_push() {
        // MCP では書き込みが同時に来る。2 人目も push が終わるまで待つ（すぐ戻ってロックの待ちで失敗しない）
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, crate::state::now_ms());
        make_lazy_fetch_due(&dp);
        slow_down_push(&repo, 2);
        dp.lazy_fetch().unwrap();
        let lock_file = dp.cfg.state_dir().unwrap().join("write.lock");
        let done: Vec<bool> = std::thread::scope(|s| {
            let waiters: Vec<_> = (0..2)
                .map(|_| {
                    s.spawn(|| {
                        dp.wait_background_push();
                        !lock_file.exists()
                    })
                })
                .collect();
            waiters.into_iter().map(|w| w.join().unwrap()).collect()
        });
        assert_eq!(done, vec![true, true]);
    }

    #[test]
    fn write_lock_waits_for_push_started_after_the_first_wait() {
        // 書き込みが別スレッドの push を待った後で、同じプロセスの別の読み取りが新しく push を始めても、
        // ロックの待ち時間（10 秒）より長い push の終わりを待ってから取る
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, crate::state::now_ms());
        // ロックの待ち（10 秒）より長い push
        slow_down_push(&repo, 12);
        let start = std::time::Instant::now();
        let dp = &dp;
        std::thread::scope(|s| {
            let held = lock(dp);
            s.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(500));
                // 読み取りの fetch のあと、持っていたロックを別スレッドの push に渡す
                assert!(dp.push_analytics_in_background(held, true, crate::state::now_ms()));
            });
            let got = dp.acquire_write_lock();
            assert!(got.is_ok(), "{:?}", got.err());
        });
        assert!(start.elapsed() >= std::time::Duration::from_secs(12));
        assert!(own_log_on_main(&repo));
    }

    #[test]
    fn zero_hit_record_deferred_by_a_long_background_push_is_written_after_waiting() {
        // 記録のロックの待ち（0.5 秒）も、flush の待ち（10 秒）も超える push の間に 0 件の検索を記録しても、
        // push が終わるのを待って書く（CLI の終わりで消えない）
        use crate::analytics::recorder::RecordOutcome;
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, crate::state::now_ms());
        slow_down_push(&repo, 12);
        let held = lock(&dp);
        let p = crate::search::SearchParams {
            query: "存在しない語".into(),
            ..Default::default()
        };
        let (r, _) = dp.search(&p).unwrap();
        assert!(dp.push_analytics_in_background(held, true, crate::state::now_ms()));
        let deferred = dp.record_zero(crate::analytics::Actor::Human, &p, &r, NOW);
        assert_eq!(deferred, RecordOutcome::Deferred);
        let settled = dp.settle_record(deferred, std::time::Duration::from_secs(10), NOW);
        assert!(matches!(settled, RecordOutcome::Written(_)), "{settled:?}");
        assert!(dp.analytics().pending.lock().unwrap().is_empty());
    }

    #[test]
    fn write_lock_is_taken_even_if_another_waiter_reaped_the_push() {
        // 書き込み W1 のロックの待ち（10 秒）が切れたとき、同じ push を別のスレッド W2 が先に待って回収していても、
        // W1 は push の後でロックを取る（待つ push が無いからといって失敗しない）
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, crate::state::now_ms());
        // ロックの待ち（10 秒）より長い push
        slow_down_push(&repo, 12);
        let start = std::time::Instant::now();
        let dp = &dp;
        std::thread::scope(|s| {
            let held = lock(dp);
            s.spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(500));
                assert!(dp.push_analytics_in_background(held, true, crate::state::now_ms()));
                std::thread::sleep(std::time::Duration::from_millis(500));
                // W2: push が終わるまで、入れ物のロックを持って待つ
                assert!(dp.wait_background_push().is_some());
            });
            let got = dp.acquire_write_lock();
            assert!(got.is_ok(), "{:?}", got.err());
        });
        assert!(start.elapsed() >= std::time::Duration::from_secs(12));
    }

    #[test]
    fn write_fetch_records_origin_head_after_push() {
        // 書き込み系の fetch で記録を push した後、fetch の状態の origin の先頭は push の後の先頭
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, NOW);
        let l = lock(&dp);
        let (_, origin) = dp.fetch_origin_with(&l, NOW, true).unwrap();
        let head = git(&repo.origin, &["rev-parse", "main"]);
        assert_eq!(origin.as_deref(), Some(head.as_str()));
        assert_eq!(recorded_origin_head(&dp).as_deref(), Some(head.as_str()));
    }

    #[test]
    fn push_failure_keeps_log_and_search_get_work() {
        let repo = repo();
        let dp = open(&repo);
        get_release(&dp, NOW);
        git(
            &repo.clone,
            &[
                "remote",
                "set-url",
                "--push",
                "origin",
                "/nonexistent/repo.git",
            ],
        );
        let before = git(&repo.origin, &["rev-parse", "main"]);
        let l = lock(&dp);
        let (err, _) = dp.fetch_origin_with(&l, NOW, true).unwrap();
        assert_eq!(err, None);
        drop(l);
        let s = load_push_state(&dp.cfg.state_dir().unwrap());
        assert_eq!(s.last_outcome.as_deref(), Some("failed"));
        assert!(s.last_error.is_some());
        assert_eq!(git(&repo.origin, &["rev-parse", "main"]), before);
        assert!(
            !crate::analytics::store::read_local(&dp.cfg.git, "Test User")
                .unwrap()
                .log
                .days
                .is_empty()
        );
        let p = GetParams {
            paths: vec!["ops/oncall.md".to_string()],
            ..Default::default()
        };
        assert_eq!(dp.get(&p).unwrap().0.docs.len(), 1);
        let (r, _) = dp
            .search(&crate::search::SearchParams {
                query: "当番".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.hits[0].doc.path, "ops/oncall.md");
    }
}
