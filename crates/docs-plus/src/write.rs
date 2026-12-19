//! AI による文書の作成・更新・削除（MCP の add / update / delete）。docs- の write.rs から移植した。
//!
//! docs- は手元のファイルを直接書き換えていたが、docs+ は次のように書く（SPEC 5.3・5.5、OPEN_DECISIONS #12・#20）。
//!
//! 1. 書く前に fetch する（他のメンバーの未マージのブランチを候補に入れるため）。基準はローカルの公開ブランチなので、
//!    fetch に失敗しても止めない。失敗は `as_of` の `fetch_status` と warnings で伝える（OPEN_DECISIONS #13）。
//! 2. 自分のブランチ（`docs+/<利用者>/<パス由来のスラッグ>`、group なら `docs+/<利用者>/g-<group>`）に積む。
//!    既にあれば、ローカルの公開ブランチを取り込んでから追加でコミットする。
//! 3. `base`（読んだときの blob）を、ローカルの公開ブランチ（自分のブランチで変えた文書ならその先頭）と比べる。
//!    origin で同じ文書が先に変わっていた場合は、PR の衝突としてレビューで見つける（OPEN_DECISIONS #20）。
//! 4. 書く前の確認（MCP_DESIGN 4章）: 似ている文書・related・逆引き・他のメンバーの未マージのブランチを
//!    候補として返し、候補ごとの判定（review）を受け取るまで書かない。`check_token` は保存せず、
//!    「引数＋候補＋ローカルの公開ブランチの先頭」のハッシュにする（OPEN_DECISIONS #4）。
//! 5. 秘密情報が文書・reason・コミットメッセージにあれば書かない（SPEC 5.6）。
//! 6. 作業ツリーと今いるブランチには触らない。`git worktree` ではなく配管コマンド（`hash-object`・`mktree`・
//!    `commit-tree`・`update-ref`）でコミットを作り、push する（OPEN_DECISIONS #12）。一時 index は使わない
//!    （Windows で使えない名前のパスが木にあると、git for Windows の `read-tree` が拒むため）。

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unicode_normalization::UnicodeNormalization;

use crate::app::DocsPlus;
use crate::config::REMOTE;
use crate::conflict::{self, Decision};
use crate::docs::{self, SIMILAR_LIMIT};
use crate::error::{Code, Error, Result};
use crate::frontmatter::{self, Meta, STATUS_ARCHIVED};
use crate::index::{DocSummary, Index};
use crate::state;
use crate::{paths, rules};

/// 書き込みのロックを待つ時間と、壊れたロックとみなすまでの時間
const LOCK_WAIT: Duration = state::BUSY_TIMEOUT;
const LOCK_STALE: Duration = Duration::from_secs(5 * 60);

/// 候補1件についての AI の判定。
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Verdict {
    pub path: String,
    pub verdict: VerdictKind,
    /// verdict が conflict のとき、report_conflict で記録した食い違いの id
    #[serde(default)]
    pub conflict_id: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerdictKind {
    /// 食い違いなし
    Ok,
    /// 食い違いあり（メンバーの判断を得たもの）
    Conflict,
}

/// 書く前に確認すべき文書。
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub path: String,
    pub title: String,
    pub summary: String,
    /// similar（似ている）/ related（related に書いた）/ backlink（この文書を参照している）/
    /// unmerged_branch（他のメンバーの未マージのブランチで変わっている）
    pub why: &'static str,
    /// unmerged_branch のとき、get の ref に渡すブランチ
    #[serde(rename = "ref", skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AddArgs {
    /// 文書フォルダからの相対パス（例: ops/oncall.md）
    pub path: String,
    pub title: String,
    pub tags: Vec<String>,
    pub summary: String,
    /// `archived` を渡すと、ふだんの検索から外す
    pub status: Option<String>,
    pub related: Vec<String>,
    pub sources: Vec<String>,
    pub body: String,
    pub reason: Option<String>,
    /// 同じ group の変更は同じブランチ・同じ PR に積む
    pub group: Option<String>,
    pub check_token: Option<String>,
    pub review: Vec<Verdict>,
}

/// 渡した項目だけを変える。status に空文字を渡すと status を外す。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct UpdateArgs {
    pub path: String,
    /// get で読んだときの blob
    pub base: String,
    pub title: Option<String>,
    pub tags: Option<Vec<String>>,
    pub summary: Option<String>,
    pub status: Option<String>,
    pub related: Option<Vec<String>>,
    pub sources: Option<Vec<String>>,
    pub body: Option<String>,
    pub reason: Option<String>,
    pub group: Option<String>,
    pub check_token: Option<String>,
    pub review: Vec<Verdict>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct DeleteArgs {
    pub path: String,
    pub base: String,
    pub reason: Option<String>,
    pub group: Option<String>,
    pub check_token: Option<String>,
    pub review: Vec<Verdict>,
}

/// 書き込みがどこまで進んだか（SPEC 5.7）。再実行しても安全。
#[derive(Debug, Clone, Serialize)]
pub struct WriteState {
    pub committed: bool,
    pub pushed: bool,
    /// PR 作成の URL（GitHub の remote のときだけ）
    pub pr_url: Option<String>,
    /// local_only / pushed / merged_on_origin / synced
    pub stage: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct WriteResult {
    /// written（書き込んだ）/ unchanged（内容に変化がない）/ needs_review（確認待ち。まだ書き込んでいない）
    pub status: &'static str,
    pub op: &'static str,
    pub path: String,
    /// 積んだブランチ
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// 書いた後の blob（次の update の base に使う）。delete と needs_review では None
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<WriteState>,
    /// needs_review のとき: 2回目の呼び出しに付ける。group を付けて書いたとき: 同じ group の後続の書き込みに付ける
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check_token: Option<String>,
    /// needs_review のとき: 食い違いが無いか確かめるべき文書
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub candidates: Vec<Candidate>,
    /// 似ている既存の文書（書いた後。重複していないかの確認用）
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub similar: Vec<DocSummary>,
    /// この文書を related に持つ文書（delete ではリンク切れになる）
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub backlinks: Vec<String>,
    /// 書き込みは行ったが、確かめてほしいこと
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// AI が次にすること（MCP では応答の外枠の next_step に移す）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_step: Option<String>,
}

/// 自分のブランチ1本の状態。
#[derive(Debug, Clone, Serialize)]
pub struct BranchInfo {
    pub branch: String,
    pub stage: &'static str,
    pub pr_url: Option<String>,
}

/// 自分のブランチの stage 別の件数（status の my_branches）。
#[derive(Debug, Clone, Default, Serialize)]
pub struct BranchCounts {
    pub local_only: usize,
    pub pushed: usize,
    pub merged_on_origin: usize,
    pub synced: usize,
    pub branches: Vec<BranchInfo>,
}

// ---------------------------------------------------------------------------
// 名前・検証・メッセージ

/// ref 名として安全な形にする（英数字と `._-` 以外は `-`。SPEC_DIFF B）。
pub(crate) fn escape_ref_part(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches(['-', '.']).replace("..", "-");
    out.trim_end_matches(".lock").to_string()
}

/// 区切りが Windows の予約名なら、予約名の部分の直後に `_` を足す（`con` → `con_`、`Aux.Team` → `Aux_.Team`）。
/// git は loose ref をファイルとして作るので、予約名の区切りのブランチは Windows では作れず、
/// ほかの OS で作って push すると Windows のメンバーの fetch が失敗する（#66）。判定は文書のパスと同じ
/// [`paths::is_windows_reserved_part`] を使い、ref 名・ファイル名・文書のパスで範囲をそろえる（#99）。
fn avoid_windows_reserved(part: &str) -> String {
    if !paths::is_windows_reserved_part(part) {
        return part.to_string();
    }
    let (base, rest) = part.split_at(part.find('.').unwrap_or(part.len()));
    format!("{base}_{rest}")
}

fn short_hash(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .take(3)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 利用者名を ref 名・ファイル名に使える形にする（空になるなら `user`。Windows の予約名は避ける）。
pub(crate) fn user_slug(user: &str) -> String {
    let u = escape_ref_part(user);
    if u.is_empty() {
        "user".to_string()
    } else {
        avoid_windows_reserved(&u)
    }
}

/// 利用者の名前空間の区切り（`docs+/` より後ろ）。ASCII 以外を含む名前は、まず NFC にそろえ、その名前から
/// slug とハッシュの両方を作る（`é` の合成形と `e` + 結合文字の分解形が、別の名前空間にならないようにする）。
/// ハッシュは `user_slug` で落ちた文字を補うための、短いものを付ける（`田中` → `user-xxxxxx`）。
/// 落ちた文字が違うだけの別の人（`田中` と `佐藤`）が、同じ名前空間を共有しないようにするため。
///
/// 記録のファイル名（`user_slug`）にはハッシュを付けない。ASCII 以外を含む名前の記録は main に push せず
/// （SEARCH_ANALYTICS 4.3）、ファイルはその人の手元にしか無いので混ざらない。付けると手元の記録が読めなくなる。
fn user_namespace_part(user: &str) -> String {
    if user.is_ascii() {
        user_slug(user)
    } else {
        let nfc: String = user.nfc().collect();
        format!("{}-{}", user_slug(&nfc), short_hash(&nfc))
    }
}

/// 利用者の名前空間（`docs+/<利用者>`）。
pub fn user_namespace(user: &str) -> String {
    format!("docs+/{}", user_namespace_part(user))
}

/// 書き込むブランチ名（SPEC 5.3）。group が無ければパス由来のスラッグ＋6桁のハッシュ。
/// 最後の区切りも Windows の予約名を避ける（`aux.v2.md` → `aux_.v2-<hash>`）。
pub fn branch_name(user: &str, path: &str, group: Option<&str>) -> String {
    let ns = user_namespace(user);
    let last = match group.map(str::trim).filter(|g| !g.is_empty()) {
        Some(g) => {
            let slug = escape_ref_part(g);
            format!(
                "g-{}-{}",
                if slug.is_empty() { "group" } else { &slug },
                short_hash(g)
            )
        }
        None => {
            let stem = path.strip_suffix(".md").unwrap_or(path);
            let slug: String = escape_ref_part(stem).chars().take(48).collect();
            let slug = slug.trim_end_matches(['-', '.']);
            let h = short_hash(path);
            if slug.is_empty() {
                h
            } else {
                format!("{slug}-{h}")
            }
        }
    };
    format!("{ns}/{}", avoid_windows_reserved(&last))
}

fn clean_list(items: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in items
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

fn validate_meta(m: &Meta) -> Result<()> {
    if m.title.trim().is_empty() {
        return Err(Error::invalid("title は必須です"));
    }
    if m.summary.trim().is_empty() {
        return Err(Error::invalid("summary は必須です（1行の要約）"));
    }
    if let Some(p) = rules::summary_problem(m.summary.trim()) {
        return Err(Error::invalid(p));
    }
    if m.tags.is_empty() {
        return Err(Error::invalid(
            "tags は1つ以上必要です（既存のタグは search や list の結果で確かめられます）",
        ));
    }
    if let Some(s) = &m.status
        && s != STATUS_ARCHIVED
    {
        return Err(Error::invalid(format!(
            "status に使えるのは {STATUS_ARCHIVED} だけです（外すときは空文字）: {s}"
        )));
    }
    for r in &m.related {
        paths::validate_doc_path(r)
            .map_err(|e| Error::invalid(format!("related のパスが不正です: {e}")))?;
    }
    for s in &m.sources {
        if !(s.starts_with("https://") || s.starts_with("http://"))
            || s.contains(char::is_whitespace)
        {
            return Err(Error::invalid(format!(
                "sources は http(s) の URL にしてください: {s}"
            )));
        }
    }
    Ok(())
}

/// 秘密情報らしき文字列があれば書かない（SPEC 5.6）。
fn reject_secrets(fields: &[(&str, &str)]) -> Result<()> {
    let hits: Vec<_> = fields
        .iter()
        .flat_map(|(name, value)| rules::find_secrets(name, value))
        .collect();
    if hits.is_empty() {
        return Ok(());
    }
    let list = hits
        .iter()
        .map(|h| format!("- {h}"))
        .collect::<Vec<_>>()
        .join("\n");
    Err(Error::new(
        Code::SecretDetected,
        format!(
            "秘密情報らしき文字列があるため、書き込みませんでした（GitHub の履歴に残ると消すのが大変なため）。\n{list}\n\
             実際の値をダミー（例: <API_KEY>、ghp_XXXX）に置き換えて、もう一度呼んでください。"
        ),
    ))
}

/// コミットメッセージに入れる、判定の記録（MCP_DESIGN 4章の固定フォーマット）。
#[derive(Debug, Default)]
struct ReviewLog {
    lines: Vec<(&'static str, String)>,
}

impl ReviewLog {
    fn push(&mut self, kind: &'static str, text: String) {
        self.lines.push((kind, text));
    }

    fn render(&self) -> Option<String> {
        if self.lines.is_empty() {
            return None;
        }
        let mut s = String::from("docs-plus-review:\n");
        for (kind, text) in &self.lines {
            let label = format!("{kind}:");
            s += &format!("  {label:<11}{text}");
            if *kind == "defer" {
                s += "   # 未判断。マージ前にリーダーが決める";
            }
            s.push('\n');
        }
        Some(s)
    }
}

fn commit_message(
    op: &str,
    path: &str,
    reason: Option<&str>,
    base: Option<&str>,
    sources: &[String],
    review: &ReviewLog,
) -> String {
    let mut msg = format!("docs+: {op} {path}\n");
    if let Some(r) = reason.map(str::trim).filter(|r| !r.is_empty()) {
        msg += &format!("\n{r}\n");
    }
    msg.push('\n');
    if let Some(b) = base {
        msg += &format!("docs-plus-base: {b}\n");
    }
    if !sources.is_empty() {
        msg += "docs-plus-sources:\n";
        for s in sources {
            msg += &format!("  - {s}\n");
        }
    }
    if let Some(r) = review.render() {
        msg += &r;
    }
    msg
}

/// remote の URL から、GitHub の PR 作成 URL を作る（SPEC 5.7。Phase 1 は gh を使わない）。
pub fn pr_url(remote_url: &str, public: &str, branch: &str) -> Option<String> {
    let u = remote_url.trim().trim_end_matches('/');
    let rest = u
        .strip_prefix("git@github.com:")
        .or_else(|| u.strip_prefix("ssh://git@github.com/"))
        .or_else(|| u.strip_prefix("https://github.com/"))
        .or_else(|| {
            // https://user@github.com/owner/repo
            u.strip_prefix("https://")
                .and_then(|r| r.split_once('@'))
                .and_then(|(_, r)| r.strip_prefix("github.com/"))
        })?;
    let repo = rest.strip_suffix(".git").unwrap_or(rest);
    let enc = |s: &str| {
        s.replace('%', "%25")
            .replace('+', "%2B")
            .replace('#', "%23")
    };
    Some(format!(
        "https://github.com/{repo}/compare/{}...{}?expand=1",
        enc(public),
        enc(branch)
    ))
}

// ---------------------------------------------------------------------------
// ロック

/// 書き込みのロック（同じ clone で複数の docs+ が同時に書かないように）。
pub(crate) struct WriteLock {
    path: PathBuf,
}

impl WriteLock {
    /// ロックを取る。別の docs+ が持っていれば、`LOCK_WAIT` まで待つ（テストで別の docs+ のロックを作る。
    /// 書き込み系・sync は、別スレッドの push も待つ `DocsPlus::acquire_write_lock` を使う）。
    #[cfg(test)]
    pub(crate) fn acquire(dir: &Path) -> Result<Self> {
        Self::acquire_within(dir, LOCK_WAIT)?.ok_or_else(|| busy_error(dir))
    }

    /// ロックを取る。別の docs+ が持っていれば、待たずに None を返す（読み取り系の lazy fetch）。
    pub(crate) fn try_acquire(dir: &Path) -> Result<Option<Self>> {
        Self::acquire_within(dir, Duration::ZERO)
    }

    /// 最大 `wait` だけ待ってロックを取る。取れなければ `Ok(None)`。
    pub(crate) fn acquire_within(dir: &Path, wait: Duration) -> Result<Option<Self>> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("write.lock");
        let start = Instant::now();
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Ok(Some(Self { path })),
                // Windows では、別のプロセスが Drop で消している最中の create_new が
                // PermissionDenied になる。AlreadyExists と同じく、待って再試行する。
                // ほかの OS の PermissionDenied は本当の権限エラー（読み取り専用など）なので、すぐ返す。
                Err(e)
                    if e.kind() == std::io::ErrorKind::AlreadyExists
                        || (cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied) =>
                {
                    let stale = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > LOCK_STALE);
                    if stale {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    let elapsed = start.elapsed();
                    if elapsed >= wait {
                        // Windows で待っても PermissionDenied のままで、ロックのファイルも無いなら、
                        // 別の docs+ が持っているのではなく権限の問題なので、そのまま返す。
                        if e.kind() == std::io::ErrorKind::PermissionDenied && !path.exists() {
                            return Err(e.into());
                        }
                        return Ok(None);
                    }
                    std::thread::sleep((wait - elapsed).min(Duration::from_millis(100)));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}

/// ロックを `LOCK_WAIT` 待っても取れなかったときのエラー。
fn busy_error(dir: &Path) -> Error {
    Error::internal(format!(
        "別の docs+ が書き込み中です。少し待ってから、もう一度呼んでください（ロック: {}）",
        dir.join("write.lock").display()
    ))
}

impl DocsPlus {
    /// 書き込み系・sync・DocsPlus::fetch のロックを取る（`WriteLock::acquire` と同じく `LOCK_WAIT` 待つ）。
    /// 同じプロセスの読み取りの fetch のあとに別スレッドで始めた push がロックを持っていれば、その終わりを待つ
    /// （push が `LOCK_WAIT` より長いと、書き込みが失敗するため）。待ち始めた後に別の読み取りが新しく push を
    /// 始めることもあるので、取れなかったときに待つ push があれば、待ってからやり直す。待つ push が無かったときも
    /// （別のスレッドが同じ push を待って回収した直後かもしれないので）、もう一度だけ `LOCK_WAIT` 待って取る。
    pub(crate) fn acquire_write_lock(&self) -> Result<WriteLock> {
        let dir = self.cfg.state_dir()?;
        self.wait_background_push();
        loop {
            if let Some(lock) = WriteLock::acquire_within(&dir, LOCK_WAIT)? {
                return Ok(lock);
            }
            if self.wait_background_push().is_none() {
                return WriteLock::acquire_within(&dir, LOCK_WAIT)?.ok_or_else(|| busy_error(&dir));
            }
        }
    }
}

impl Drop for WriteLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

// ---------------------------------------------------------------------------
// 書き込みの準備（fetch・ブランチ）

/// 書き込みの準備ができた状態。
struct Prep {
    _lock: WriteLock,
    fetch_error: Option<String>,
    /// ローカルの公開ブランチの先頭（読み書きの基準。OPEN_DECISIONS #20）
    public: String,
    index: std::sync::Arc<Index>,
    branch: String,
    /// 自分のブランチの今の先頭（無ければ None）
    tip: Option<String>,
    /// 新しいコミットの親（自分のブランチの先頭に公開ブランチを取り込んだもの。無ければ公開ブランチ）
    base: String,
    /// push のときに上書きを許す、リモートの先頭（マージ済みのブランチを作り直したとき）
    lease: Option<String>,
    /// fetch した後の origin の公開ブランチの先頭（無ければ None）
    origin_public: Option<String>,
}

enum Gate {
    /// 書き込んでよい
    Proceed {
        log: ReviewLog,
        notes: Vec<String>,
        /// 両方残すと判断された相手（判断ファイルを同じコミットに入れる）
        keep_both: Vec<conflict::Conflict>,
        /// コミットメッセージに判断を残す食い違い（コミットしたら記録を消す）
        consumed: Vec<i64>,
        /// group を付けて確認を通ったとき、同じ group の後続の書き込みに使える check_token
        group_token: Option<String>,
    },
    /// 書き込まずに確認を求める
    Review(Box<WriteResult>),
}

impl DocsPlus {
    fn tree_of(&self, commit: &str) -> Result<String> {
        self.cfg
            .git
            .text(&["rev-parse", &format!("{commit}^{{tree}}")])
    }

    fn is_ancestor(&self, a: &str, b: &str) -> bool {
        self.cfg
            .git
            .run(&["merge-base", "--is-ancestor", a, b])
            .is_ok()
    }

    /// 自分のブランチが変えた文書（公開ブランチとの共通祖先からの差分。文書フォルダと判断ファイル）。
    fn changed_paths(&self, public: &str, tip: &str) -> Result<Vec<String>> {
        let mut args = vec![
            // 文書フォルダの名前の `[` `]` を glob として読ませない（`Git::changed_paths_since_merge_base` と同じ。#105）
            "--literal-pathspecs".to_string(),
            "diff".into(),
            "--name-only".into(),
            "-z".into(),
            "--no-renames".into(),
            format!("{public}...{tip}"),
            "--".into(),
            conflict::DECISIONS_DIR.into(),
        ];
        if !self.cfg.docs_dir.is_empty() {
            args.push(self.cfg.docs_dir.clone());
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.cfg.git.run(&refs)?;
        Ok(out
            .split(|b| *b == 0)
            .filter(|r| !r.is_empty())
            .map(|r| String::from_utf8_lossy(r).into_owned())
            .collect())
    }

    /// ブランチの変更がすべて `public` に入っているか（内容で判定する。SPEC 5.4）。
    fn merged_into(&self, public: &str, tip: &str) -> Result<bool> {
        // merge コミット・fast-forward でマージされた（先頭が public の祖先）
        if self.is_ancestor(tip, public) {
            return Ok(true);
        }
        let changed = self.changed_paths(public, tip)?;
        if changed.is_empty() {
            return Ok(false);
        }
        Ok(changed
            .iter()
            .all(|p| self.cfg.git.blob_oid(public, p) == self.cfg.git.blob_oid(tip, p)))
    }

    fn prepare(&self, path: &str, group: Option<&str>) -> Result<Prep> {
        // 読み取りの fetch のあとに別スレッドで始めた push がロックを持っていれば、終わるのを待ってから取る
        let lock = self.acquire_write_lock()?;
        let git = &self.cfg.git;

        // 1. fetch する。失敗しても止めない（基準はローカルの公開ブランチ。OPEN_DECISIONS #13・#20）
        let (fetch_error, origin_public) = self.fetch_origin(&lock)?;
        self.check_namespace_case()?;
        let Some((_, public)) = self.cfg.read_ref() else {
            let hint = if origin_public.is_some() {
                "origin にはあるので、sync でローカルに作ってください"
            } else {
                "少なくとも1コミットが必要です（SPEC 5.9）"
            };
            return Err(Error::new(
                Code::NotFound,
                format!(
                    "ローカルの公開ブランチ（{}）がありません。{hint}",
                    self.cfg.public_branch
                ),
            ));
        };
        let index = self.index()?;

        // 2. 書くブランチを決める
        let branch = branch_name(&self.cfg.user, path, group);
        let local_ref = format!("refs/heads/{branch}");
        let remote_ref = format!("refs/remotes/{REMOTE}/{branch}");
        let local_tip = git.resolve_commit(&local_ref);
        let remote_tip = git.resolve_commit(&remote_ref);
        // ローカルが無い・遅れているなら、リモートの先頭から続ける（別のマシンで書いた分）
        let tip = self.newer_tip(local_tip.clone(), remote_tip.clone());

        // group を付けたのに、その文書が別の自分のブランチに積まれていたら止める（自動では移さない）
        if group.is_some() {
            let own = self.own_branches()?;
            let repo_path = self.cfg.repo_path(path);
            for (name, b_tip) in own {
                if name == branch || self.merged(&public, origin_public.as_deref(), &b_tip)? {
                    continue;
                }
                if self.changed_paths(&public, &b_tip)?.contains(&repo_path) {
                    return Err(Error::invalid(format!(
                        "{path} は既に自分の別のブランチ {name} に積まれています。group を付けずに書くか、そのブランチの PR を先に片付けてください（自動では移しません）"
                    )));
                }
            }
        }

        let mut lease = None;
        let base = match &tip {
            None => public.clone(),
            Some(t) if self.merged(&public, origin_public.as_deref(), t)? => {
                // マージ済み（origin だけで済んでいても）: ローカルの公開ブランチから作り直す
                // （リモートに残っていれば上書きを許す）
                lease = remote_tip.clone();
                public.clone()
            }
            Some(t) if self.is_ancestor(&public, t) => t.clone(),
            Some(t) => {
                // 3. 自分のブランチに公開ブランチを取り込む（作業ツリーを使わない merge-tree）
                let out = git.run(&["merge-tree", "--write-tree", "--no-messages", t, &public]);
                let tree = match out {
                    Ok(o) => String::from_utf8_lossy(&o)
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .to_string(),
                    Err(_) => {
                        return Err(Error::new(
                            Code::Git,
                            format!(
                                "自分のブランチ {branch} に公開ブランチ {} を取り込むと衝突します。自動では直しません。\n\
                                 手順: git switch {branch} → git merge {} → 衝突を直して commit → git push してから、もう一度呼んでください",
                                self.cfg.public_branch, self.cfg.public_branch
                            ),
                        ));
                    }
                };
                let msg = format!("Merge {} into {branch}", self.cfg.public_branch);
                git.text_with_input(
                    &["commit-tree", &tree, "-p", t, "-p", &public, "-F", "-"],
                    msg.as_bytes(),
                )?
            }
        };
        Ok(Prep {
            _lock: lock,
            fetch_error,
            public,
            index,
            branch,
            tip,
            base,
            lease,
            origin_public,
        })
    }

    /// fetch して結果を状態 DB に記録し、最後に検索の記録の push を試す（結果はログだけ。Err にしない）。
    /// 呼び出し元が lock を持っていること（push は渡されたロックを使い、取り直さない）。返り値は（失敗の理由, fetch 後の origin の公開ブランチの先頭）。
    pub(crate) fn fetch_origin(
        &self,
        lock: &WriteLock,
    ) -> Result<(Option<String>, Option<String>)> {
        self.fetch_origin_with(lock, crate::state::now_ms(), true)
    }

    /// `fetch_origin` の本体。`allow_push` が false なら記録の push はしない（保留分の記録をローカルに書くだけ。
    /// `sync --dry-run` と、push を別スレッドで行う読み取りの fetch）。`now_ms` はテストで時刻を固定するために渡せる。
    pub(crate) fn fetch_origin_with(
        &self,
        lock: &WriteLock,
        now_ms: i64,
        allow_push: bool,
    ) -> Result<(Option<String>, Option<String>)> {
        let git = &self.cfg.git;
        // docs+ の外の fetch が入れた名前を、fetch が失敗して FETCH_HEAD が空になる前に足しておく
        let _ = self.add_outside_fetch_namespaces();
        let fetch_error = git.fetch(REMOTE).err().map(|e| e.message);
        // 確認のための記録なので、覚えられなくても fetch の結果は変えない
        let _ = self.remember_origin_namespaces();
        let fetched_public = git.resolve_commit(&self.cfg.origin_public_ref());
        self.with_conn(|c| match (&fetch_error, &fetched_public) {
            (None, Some(head)) => state::record_fetch(c, Ok(head)),
            (None, None) => state::record_fetch(
                c,
                Err(&format!(
                    "origin に公開ブランチ {} がありません",
                    self.cfg.public_branch
                )),
            ),
            (Some(e), _) => state::record_fetch(c, Err(e)),
        })?;
        // allow_push が false のときは「fetch していない」扱いにする（保留分の書き込みだけ行い、push しない）
        // 失敗は push の側で（資格情報を伏せて）ログに出し、保存してある
        let outcome = self.analytics_after_fetch(lock, fetch_error.is_none() && allow_push, now_ms);
        tracing::debug!("検索の行動の記録の push: {outcome:?}");
        // push で origin の公開ブランチが進んだかもしれないので、取り直す（呼び出し元に最新を返す）
        let origin_public = git.resolve_commit(&self.cfg.origin_public_ref());
        // 進んだときは、上で記録した先頭（push の前の値）も直す
        if let (crate::analytics::push::PushOutcome::Pushed { .. }, Some(head)) =
            (&outcome, &origin_public)
        {
            self.note_origin_head_after_push(head);
        }
        Ok((fetch_error, origin_public))
    }

    /// fetch が origin に届いたら、origin の書き込みブランチの名前空間（`docs+/` の直下の名前）を
    /// 状態のフォルダに覚えておく（前に覚えた名前は置き換える）。
    ///
    /// 名前は FETCH_HEAD から取る。git は fetch のたびに FETCH_HEAD を書き直し、origin の ref の名前を
    /// そのままの綴りで書く（ref をローカルに書けずに失敗したときも書き、届かなかったときは空にする）。
    /// ローカルの ref の一覧と違って、先にできたフォルダの綴りに引きずられない。lazy fetch・sync の
    /// fetch でも覚えるので、後でオフラインで書くときにも使える。
    fn remember_origin_namespaces(&self) -> Result<()> {
        let fetch_head = self.read_fetch_head()?;
        if fetch_head.trim().is_empty() {
            return Ok(());
        }
        self.save_origin_namespaces(&namespaces_of(&fetch_head_branches(&fetch_head)))
    }

    /// docs+ の fetch の前に、いまの FETCH_HEAD（前の fetch が書いたもの。手や VS Code の
    /// `git fetch` など docs+ の外のもの）の名前空間を、覚えた名前に足す（置き換えない）。
    /// docs+ の fetch が失敗すると FETCH_HEAD が空になり、外の fetch で入った名前を見逃すため。
    ///
    /// 前の FETCH_HEAD は `git fetch origin main` のような一部だけのものかもしれないので和集合にする。
    /// まだ覚えていないとき（`origin-namespaces` が無いとき）は何もしない。書くと、`check_namespace_case` の
    /// ref の一覧への切り替えが効かなくなる。別のリモート（`git fetch upstream`）や、別の worktree の
    /// 古い FETCH_HEAD に残った prune 済みの名前を足さないよう、`refs/remotes/origin/docs+/` の
    /// ref の一覧にあるブランチ（大文字小文字は無視。一覧の名前は先にできたフォルダの綴りに引きずられる）の
    /// 名前空間だけを足す。足すものが無ければ書き直さない。
    fn add_outside_fetch_namespaces(&self) -> Result<()> {
        let Some(mut saved) = self.saved_origin_namespaces()? else {
            return Ok(());
        };
        let listed: Vec<String> = self
            .origin_listed_branches()?
            .iter()
            .map(|b| b.to_ascii_lowercase())
            .collect();
        let outside: Vec<String> = fetch_head_branches(&self.read_fetch_head()?)
            .into_iter()
            .filter(|b| listed.contains(&b.to_ascii_lowercase()))
            .collect();
        let before = saved.len();
        saved.extend(namespaces_of(&outside));
        saved.sort();
        saved.dedup();
        if saved.len() == before {
            return Ok(());
        }
        self.save_origin_namespaces(&saved)
    }

    /// FETCH_HEAD の中身。無い・読めないときは空。
    fn read_fetch_head(&self) -> Result<String> {
        let path = self
            .cfg
            .git
            .text(&["rev-parse", "--git-path", "FETCH_HEAD"])?;
        Ok(std::fs::read_to_string(self.cfg.git.root().join(path)).unwrap_or_default())
    }

    /// fetch で覚えた名前空間。まだ覚えていなければ None。
    fn saved_origin_namespaces(&self) -> Result<Option<Vec<String>>> {
        Ok(
            std::fs::read_to_string(self.cfg.state_dir()?.join(ORIGIN_NAMESPACES_FILE))
                .ok()
                .map(|saved| saved.lines().map(str::to_string).collect()),
        )
    }

    fn save_origin_namespaces(&self, names: &[String]) -> Result<()> {
        let dir = self.cfg.state_dir()?;
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(ORIGIN_NAMESPACES_FILE), names.join("\n"))?;
        Ok(())
    }

    /// 前に fetch した ref の一覧（`refs/remotes/origin/docs+/` より後ろのブランチ名）。
    fn origin_listed_branches(&self) -> Result<Vec<String>> {
        let prefix = format!("refs/remotes/{REMOTE}/docs+/");
        Ok(self
            .cfg
            .git
            .text(&["for-each-ref", "--format=%(refname)", &prefix])?
            .lines()
            .filter_map(|r| r.strip_prefix(&prefix).map(str::to_string))
            .collect())
    }

    /// 自分の名前空間と大文字小文字だけが違う名前空間（`docs+/Moto/` に対する `docs+/moto/`）が
    /// origin にあれば、書く前に止める。
    ///
    /// 大文字小文字を区別しないファイルシステム（Windows・macOS の既定）では、git の loose ref の
    /// フォルダが同じになる。そのため相手のブランチを自分のブランチとして読んで積み増したり
    /// （同じ文書なら同じブランチ名になる）、fetch が失敗したりする。
    ///
    /// origin の名前空間は、fetch で覚えたもの（`remember_origin_namespaces`。綴りが正確）で確かめる。
    /// 覚えた名前には、docs+ の外の fetch で入ったもの（`add_outside_fetch_namespaces`）も入る。
    /// まだ覚えていない（docs+ の fetch が一度も origin に届いていない）ときだけ、前に fetch した ref の
    /// 一覧で確かめる。一覧の名前は先にできたフォルダの綴りに引きずられ、自分の ref が相手の綴りで
    /// 見えることもあるので、覚えた名前があればそちらを優先する。
    fn check_namespace_case(&self) -> Result<()> {
        let part = user_namespace_part(&self.cfg.user);
        let names = match self.saved_origin_namespaces()? {
            Some(saved) => saved,
            None => self.origin_listed_branches()?,
        };
        let found = case_variant_namespaces(&part, names.iter().map(String::as_str));
        if found.is_empty() {
            return Ok(());
        }
        Err(Error::new(
            Code::Git,
            format!(
                "origin に、自分の名前空間 docs+/{part}/ と大文字小文字だけが違う名前空間 {} があるので、書き込みを止めました。\
                 Windows・macOS では git の ref のフォルダが同じになり、相手のブランチを自分のものと取り違えたり、fetch が失敗したりします。\
                 別の人の名前空間なら、.docs-plus/config.local.toml の [user] name を大文字小文字以外も違う名前にしてください。\
                 以前に自分が別の綴りで書いたものなら、[user] name をその綴りに戻してください",
                found
                    .iter()
                    .map(|n| format!("docs+/{n}/"))
                    .collect::<Vec<_>>()
                    .join("、")
            ),
        ))
    }

    /// ブランチの変更が、ローカルの公開ブランチか origin の公開ブランチのどちらかにすべて入っているか。
    fn merged(&self, local: &str, origin: Option<&str>, tip: &str) -> Result<bool> {
        Ok(self.merged_into(local, tip)?
            || match origin {
                Some(o) => self.merged_into(o, tip)?,
                None => false,
            })
    }

    /// 自分のブランチ（ローカル）。返り値は（ブランチ名, 先頭）。
    fn own_branches(&self) -> Result<Vec<(String, String)>> {
        let ns = user_namespace(&self.cfg.user);
        let out = self.cfg.git.text(&[
            "for-each-ref",
            "--format=%(refname:strip=2) %(objectname)",
            &format!("refs/heads/{ns}/"),
        ])?;
        Ok(out
            .lines()
            .filter_map(|l| l.rsplit_once(' '))
            .map(|(n, o)| (n.to_string(), o.to_string()))
            .collect())
    }

    /// 自分のブランチの先頭として使う方。ローカルが無い・遅れているなら、リモートの先頭（別のマシンで書いた分）。
    fn newer_tip(&self, local: Option<String>, remote: Option<String>) -> Option<String> {
        match (local, remote) {
            (Some(l), Some(r)) if l != r && self.is_ancestor(&l, &r) => Some(r),
            (Some(l), _) => Some(l),
            (None, r) => r,
        }
    }

    /// 自分のブランチ（ローカルと origin。別のマシンで push した分も入れる）のうち、先頭が `public` の
    /// 祖先でないもの（merge コミット・fast-forward でマージ済みのものは 1 回の for-each-ref で除く）。
    /// 返り値は（ブランチ名, 先頭, ローカルと origin のどちらにあるか）。先頭は `prepare` と同じく `newer_tip` で選ぶ。
    fn own_branch_tips(&self, public: &str) -> Result<Vec<(String, String, OwnRefs)>> {
        let git = &self.cfg.git;
        let ns = user_namespace(&self.cfg.user);
        let local_prefix = format!("refs/heads/{ns}/");
        let remote_prefix = format!("refs/remotes/{REMOTE}/{ns}/");
        let out = git.text(&[
            "for-each-ref",
            &format!("--no-merged={public}"),
            "--format=%(refname) %(objectname)",
            &local_prefix,
            &remote_prefix,
        ])?;
        let mut tips: std::collections::BTreeMap<String, (Option<String>, Option<String>)> =
            Default::default();
        for (refname, tip) in out.lines().filter_map(|l| l.rsplit_once(' ')) {
            let tip = Some(tip.to_string());
            if let Some(rest) = refname.strip_prefix(&local_prefix) {
                tips.entry(format!("{ns}/{rest}")).or_default().0 = tip;
            } else if let Some(rest) = refname.strip_prefix(&remote_prefix) {
                tips.entry(format!("{ns}/{rest}")).or_default().1 = tip;
            }
        }
        Ok(tips
            .into_iter()
            .filter_map(|(name, (local, remote))| {
                let refs = OwnRefs {
                    local: local.is_some(),
                    remote: remote.is_some(),
                };
                Some((name, self.newer_tip(local, remote)?, refs))
            })
            .collect())
    }

    /// status の my_branches。stage は git から毎回出す（OPEN_DECISIONS #21）。
    ///
    /// - `synced`: ブランチで変えた文書の blob が、ローカルの公開ブランチとすべて一致する
    /// - `merged_on_origin`: 同じく、`origin/<公開ブランチ>` とすべて一致する（ローカルはまだ）
    /// - `pushed` / `local_only`: 自分のブランチの先頭が `origin/<自分のブランチ>` に入っているか
    pub(crate) fn my_branches(&self) -> Result<BranchCounts> {
        let mut counts = BranchCounts::default();
        let local_public = self.cfg.git.resolve_commit(&self.cfg.local_public_ref());
        let origin_public = self.cfg.git.resolve_commit(&self.cfg.origin_public_ref());
        let remote = self.cfg.git.remote_url(REMOTE);
        for (name, tip) in self.own_branches()? {
            let remote_tip = self
                .cfg
                .git
                .resolve_commit(&format!("refs/remotes/{REMOTE}/{name}"));
            let pushed = remote_tip
                .as_ref()
                .is_some_and(|r| *r == tip || self.is_ancestor(&tip, r));
            let merged_into = |public: &Option<String>| -> Result<bool> {
                match public {
                    Some(p) => self.merged_into(p, &tip),
                    None => Ok(false),
                }
            };
            let stage = if merged_into(&local_public)? {
                "synced"
            } else if merged_into(&origin_public)? {
                "merged_on_origin"
            } else if pushed {
                "pushed"
            } else {
                "local_only"
            };
            match stage {
                "synced" => counts.synced += 1,
                "merged_on_origin" => counts.merged_on_origin += 1,
                "pushed" => counts.pushed += 1,
                _ => counts.local_only += 1,
            }
            counts.branches.push(BranchInfo {
                pr_url: (stage == "pushed")
                    .then(|| {
                        remote
                            .as_deref()
                            .and_then(|u| pr_url(u, &self.cfg.public_branch, &name))
                    })
                    .flatten(),
                branch: name,
                stage,
            });
        }
        Ok(counts)
    }

    // -----------------------------------------------------------------------
    // 書く前の確認

    /// 他のメンバーの未マージのブランチで変わっている文書のうち、`paths` に入るもの。
    fn unmerged_candidates(&self, public: &str, paths_: &[String]) -> Result<Vec<Candidate>> {
        let git = &self.cfg.git;
        let mine = format!("{REMOTE}/{}/", user_namespace(&self.cfg.user));
        let out = git.text(&[
            "for-each-ref",
            "--format=%(refname:strip=2)",
            &format!("refs/remotes/{REMOTE}/"),
        ])?;
        let mut found = Vec::new();
        for r in out.lines() {
            if r == format!("{REMOTE}/HEAD")
                || r == format!("{REMOTE}/{}", self.cfg.public_branch)
                || r.starts_with(&mine)
                || r == REMOTE
            {
                continue;
            }
            let Some(r_tip) = git.resolve_commit(&format!("refs/remotes/{r}")) else {
                continue;
            };
            for repo_path in self.changed_paths(public, &r_tip)? {
                let Some(id) = self.cfg.doc_id(&repo_path) else {
                    continue;
                };
                if !paths_.iter().any(|p| p == id) {
                    continue;
                }
                let blob = git.blob_oid(&r_tip, &repo_path);
                // 内容が公開ブランチと同じなら、もうマージされている
                if blob == git.blob_oid(public, &repo_path) {
                    continue;
                }
                let branch = r.strip_prefix(&format!("{REMOTE}/")).unwrap_or(r);
                let (title, summary) = match blob
                    .and_then(|o| git.read_blobs(std::slice::from_ref(&o)).ok()?.remove(&o))
                {
                    Some(bytes) => {
                        let p = frontmatter::parse(&String::from_utf8_lossy(&bytes), id);
                        (p.meta.title, p.meta.summary)
                    }
                    None => ("（このブランチで削除）".into(), String::new()),
                };
                found.push(Candidate {
                    path: id.to_string(),
                    title,
                    summary,
                    why: "unmerged_branch",
                    git_ref: Some(format!("{REMOTE}/{branch}")),
                });
            }
        }
        Ok(found)
    }

    fn candidates(
        &self,
        prep: &Prep,
        path: &str,
        meta: Option<&Meta>,
        with_backlinks: bool,
    ) -> Result<Vec<Candidate>> {
        let idx = &prep.index;
        // 判断ファイルは自分のブランチの先頭（公開ブランチを取り込んだもの）から読む。
        // コミットして記録を消した後、マージ前に同じ組をまた聞かないように
        let skip = conflict::keep_both_partners(
            self.conflicts(),
            &self.cfg.git,
            Some(&prep.base),
            idx,
            path,
        )?;
        let mut out: Vec<Candidate> = Vec::new();
        let push = |c: Candidate, out: &mut Vec<Candidate>| {
            if (c.path != path || c.why == "unmerged_branch")
                && !skip.contains(&c.path)
                && !out
                    .iter()
                    .any(|o| o.path == c.path && o.git_ref == c.git_ref)
            {
                out.push(c);
            }
        };
        let from_doc = |p: &str, why: &'static str| {
            idx.get(p).map(|d| Candidate {
                path: d.path.clone(),
                title: d.meta.title.clone(),
                summary: d.meta.summary.clone(),
                why,
                git_ref: None,
            })
        };
        if let Some(m) = meta {
            for s in docs::similar(idx, &m.title, &m.tags, &m.summary, path, SIMILAR_LIMIT) {
                if let Some(c) = from_doc(&s.path, "similar") {
                    push(c, &mut out);
                }
            }
            for r in &m.related {
                if let Some(c) = from_doc(r, "related") {
                    push(c, &mut out);
                }
            }
        }
        if with_backlinks {
            for b in idx.backlinks(path) {
                if let Some(c) = from_doc(&b.path, "backlink") {
                    push(c, &mut out);
                }
            }
        }
        let mut watch: Vec<String> = vec![path.to_string()];
        watch.extend(out.iter().map(|c| c.path.clone()));
        if let Some(m) = meta {
            watch.extend(m.related.iter().cloned());
        }
        for c in self.unmerged_candidates(&prep.public, &watch)? {
            push(c, &mut out);
        }
        Ok(out)
    }

    /// 書く前の確認の check_token（OPEN_DECISIONS #4）。保存せず、受け取ったときに作り直して照合する。
    ///
    /// 引数（の指紋）・候補・ローカルの公開ブランチの先頭から作るので、内容を変えた・候補が変わった・
    /// 公開ブランチが進んだ、のどれかで無効になる。目的は候補を読まずに書くのを止めることで、
    /// 偽造を防ぐことではないので、署名の鍵は持たない。
    fn check_token(op: &str, fingerprint: &str, candidates: &[Candidate], public: &str) -> String {
        let mut cands: Vec<String> = candidates
            .iter()
            .map(|c| format!("{}@{}", c.path, c.git_ref.as_deref().unwrap_or("")))
            .collect();
        cands.sort();
        token_hash(&format!(
            "check\n{op}\n{fingerprint}\n{}\n{public}",
            cands.join("\n")
        ))
    }

    /// group の確認済みを表す check_token（MCP_DESIGN 5章）。公開ブランチが進むまで、同じ group の後続の書き込みに使える。
    fn group_token(&self, group: &str, public: &str) -> String {
        token_hash(&format!("group\n{}\n{group}\n{public}", self.cfg.user))
    }

    #[allow(clippy::too_many_arguments)]
    fn gate(
        &self,
        op: &'static str,
        path: &str,
        fingerprint: &str,
        candidates: Vec<Candidate>,
        token: Option<&str>,
        review: &[Verdict],
        group: Option<&str>,
        public: &str,
    ) -> Result<Gate> {
        let group = group.map(str::trim).filter(|g| !g.is_empty());
        let token = token.map(str::trim).filter(|t| !t.is_empty());
        let group_token = group.map(|g| self.group_token(g, public));

        // align_old: group の最初の確認で group 全体を確認済みとする（MCP_DESIGN 5章）
        if let (Some(t), Some(g), Some(gt)) = (token, group, &group_token)
            && t == gt
        {
            let mut log = ReviewLog::default();
            log.push("ok", format!("group {g} の確認済み（check_token）"));
            return Ok(Gate::Proceed {
                log,
                notes: Vec::new(),
                keep_both: Vec::new(),
                consumed: Vec::new(),
                group_token,
            });
        }

        if candidates.is_empty() {
            return Ok(Gate::Proceed {
                log: ReviewLog::default(),
                notes: Vec::new(),
                keep_both: Vec::new(),
                consumed: Vec::new(),
                group_token: None,
            });
        }

        let expected = Self::check_token(op, fingerprint, &candidates, public);
        if token != Some(expected.as_str()) {
            let mut r = self.needs_review(op, path, expected, candidates);
            if token.is_some() {
                r.next_step = r.next_step.map(|s| {
                    format!("check_token が無効でした（内容が変わった・候補が変わった・公開ブランチが進んだ）。確認からやり直してください。{s}")
                });
            }
            return Ok(Gate::Review(Box::new(r)));
        }

        let missing: Vec<&str> = candidates
            .iter()
            .filter(|c| !review.iter().any(|v| v.path == c.path))
            .map(|c| c.path.as_str())
            .collect();
        if !missing.is_empty() {
            return Err(Error::invalid(format!(
                "review に判定がない候補があります: {}。各候補を get で読み、verdict を入れてください",
                missing.join(", ")
            )));
        }

        let mut log = ReviewLog::default();
        let mut notes = Vec::new();
        let mut keep_both = Vec::new();
        let mut consumed = Vec::new();
        for c in &candidates {
            let Some(v) = review.iter().find(|v| v.path == c.path) else {
                continue;
            };
            if v.verdict == VerdictKind::Ok {
                log.push("ok", c.path.clone());
                continue;
            }
            let Some(id) = v.conflict_id else {
                return Err(Error::new(
                    Code::NeedsDecision,
                    format!(
                        "{} は verdict: conflict ですが conflict_id がありません。report_conflict でメンバーに判断を聞いてください",
                        v.path
                    ),
                ));
            };
            let Some(cf) = self.conflicts().get(id)? else {
                return Err(Error::new(
                    Code::NotFound,
                    format!(
                        "食い違いが見つかりません: {id}（「新しい方を書かない」と判断されたものは記録を残しません。その場合は書き込みをやめてください）"
                    ),
                ));
            };
            if cf.path_new != v.path && cf.path_old != v.path {
                return Err(Error::invalid(format!(
                    "食い違い {id} は {} についてのものではありません",
                    v.path
                )));
            }
            let pair = format!("{} <-> {}", cf.path_new, cf.path_old);
            match cf.decision {
                None => {
                    return Err(Error::new(
                        Code::NeedsDecision,
                        format!(
                            "食い違い {id} は、まだメンバーの判断がありません。report_conflict で聞くか、チャットで聞いて resolve_conflict で記録してください。AI が自分で判断してはいけません"
                        ),
                    ));
                }
                Some(Decision::DropNew) => {
                    return Err(Error::new(
                        Code::NeedsDecision,
                        format!(
                            "メンバーが「新しい方を書かない」と判断しました（食い違い {id}）。書き込みはやめてください"
                        ),
                    ));
                }
                Some(Decision::AlignOld) => {
                    log.push("align_old", pair);
                    notes.push(format!(
                        "メンバーの判断（食い違い {id}）: 同じ group で {} を update し、いま書いた内容に合わせてください（同じ PR にまとまります）",
                        cf.path_old
                    ));
                    consumed.push(id);
                }
                Some(Decision::KeepBoth) => {
                    log.push("keep_both", pair);
                    consumed.push(id);
                    keep_both.push(cf);
                }
                Some(Decision::Defer) => {
                    log.push("defer", pair);
                    consumed.push(id);
                }
            }
        }
        Ok(Gate::Proceed {
            log,
            notes,
            keep_both,
            consumed,
            // 同じ group の後続の書き込みにも使えるようにする
            group_token,
        })
    }

    fn needs_review(
        &self,
        op: &'static str,
        path: &str,
        token: String,
        candidates: Vec<Candidate>,
    ) -> WriteResult {
        WriteResult {
            status: "needs_review",
            op,
            path: path.to_string(),
            branch: None,
            blob: None,
            state: None,
            check_token: Some(token),
            candidates,
            similar: Vec::new(),
            backlinks: Vec::new(),
            warnings: Vec::new(),
            next_step: Some(
                "まだ書き込んでいません。candidates の各文書を get で読み（ref があればそれも渡す）、書こうとしている内容と食い違いが無いか確かめてください。\
                 食い違いがあれば report_conflict でメンバーに判断を聞いてください（AI が自分で判断してはいけません）。\
                 その後、同じ引数に check_token と review（候補ごとに {path, verdict: ok | conflict, conflict_id}）を付けて、もう一度呼んでください。"
                    .into(),
            ),
        }
    }

    // -----------------------------------------------------------------------
    // コミットと push

    /// `base` の上に、`changes`（パス → 内容。None は削除）を載せたコミットを作り、ブランチを進めて push する。
    fn commit_and_push(
        &self,
        prep: &Prep,
        changes: &[(String, Option<String>)],
        message: &str,
    ) -> Result<(WriteState, bool)> {
        let git = &self.cfg.git;
        // 一時 index は使わない（Windows で使えない名前のパスが木にあると read-tree が拒むため）
        let mut blobs = Vec::with_capacity(changes.len());
        for (repo_path, content) in changes {
            let oid = match content {
                Some(c) => Some(git.hash_object(c.as_bytes(), true)?),
                None => None,
            };
            blobs.push((repo_path.as_str(), oid));
        }
        let edits: Vec<(&str, Option<&str>)> = blobs
            .iter()
            .map(|(path, oid)| (*path, oid.as_deref()))
            .collect();
        let base_tree = self.tree_of(&prep.base)?;
        let tree = git.edit_tree(&base_tree, &edits)?;

        let local_ref = format!("refs/heads/{}", prep.branch);
        let mut committed_now = false;
        let head = if tree == base_tree {
            // 同じ内容のコミットが既にある（オフラインの add の再実行など）。コミットを増やさない
            prep.base.clone()
        } else {
            committed_now = true;
            git.text_with_input(
                &["commit-tree", &tree, "-p", &prep.base, "-F", "-"],
                message.as_bytes(),
            )?
        };
        if prep.tip.as_deref() != Some(head.as_str()) {
            let old = git.resolve_commit(&local_ref).unwrap_or_default();
            let mut args = vec!["update-ref", "-m", "docs+", &local_ref, &head];
            if !old.is_empty() {
                args.push(&old);
            }
            git.run(&args)?;
        }

        // push（失敗しても commit までは残り、再実行で push だけが進む）
        let remote_ref = format!("refs/remotes/{REMOTE}/{}", prep.branch);
        let already = git.resolve_commit(&remote_ref).as_deref() == Some(head.as_str());
        let pushed = already || {
            let spec = format!("{local_ref}:refs/heads/{}", prep.branch);
            let lease;
            let mut args = vec!["push", "--quiet"];
            if let Some(l) = &prep.lease {
                lease = format!("--force-with-lease=refs/heads/{}:{l}", prep.branch);
                args.push(&lease);
            }
            args.extend([REMOTE, spec.as_str()]);
            git.run(&args).is_ok()
        };
        let pr = pushed
            .then(|| {
                git.remote_url(REMOTE)
                    .and_then(|u| pr_url(&u, &self.cfg.public_branch, &prep.branch))
            })
            .flatten();
        Ok((
            WriteState {
                committed: true,
                pushed,
                pr_url: pr,
                stage: if pushed { "pushed" } else { "local_only" },
            },
            committed_now,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        &self,
        op: &'static str,
        prep: &Prep,
        path: &str,
        content: Option<&str>,
        base: Option<&str>,
        meta: Option<&Meta>,
        reason: Option<&str>,
        gate: Gate,
        mut warnings: Vec<String>,
    ) -> Result<WriteResult> {
        let Gate::Proceed {
            mut log,
            mut notes,
            mut keep_both,
            mut consumed,
            group_token,
        } = gate
        else {
            unreachable!("Review は呼び出し側で返す")
        };
        // ローカルで「両方残す」と判断済みの組（候補から外れたもの）も、判断ファイルがまだ
        // 公開ブランチに無ければ同じコミットに入れる（PR でレビューされ、全員に届くように）
        if op != "delete" {
            for cf in self.conflicts().local_keep_both(path)? {
                let file = conflict::pair_file(&cf.path_new, &cf.path_old);
                consumed.push(cf.id);
                if keep_both.iter().any(|k| k.id == cf.id)
                    || self.cfg.git.blob_oid(&prep.public, &file).is_some()
                {
                    continue;
                }
                log.push("keep_both", format!("{} <-> {}", cf.path_new, cf.path_old));
                keep_both.push(cf);
            }
        }
        let repo_path = self.cfg.repo_path(path);
        let new_blob = match content {
            Some(c) => Some(self.cfg.git.hash_object(c.as_bytes(), false)?),
            None => None,
        };
        let mut changes = vec![(repo_path, content.map(str::to_string))];
        for cf in &keep_both {
            let blob_of = |p: &str| {
                if p == path {
                    new_blob.clone().unwrap_or_default()
                } else {
                    prep.index
                        .get(p)
                        .map(|d| d.blob.clone())
                        .unwrap_or_default()
                }
            };
            let (file, yaml) = conflict::keep_both_file(
                &cf.path_new,
                &blob_of(&cf.path_new),
                &cf.path_old,
                &blob_of(&cf.path_old),
                cf.note.as_deref(),
            )?;
            changes.push((file, Some(yaml)));
        }
        let sources = meta.map(|m| m.sources.clone()).unwrap_or_default();
        let message = commit_message(op, path, reason, base, &sources, &log);
        // コミットメッセージも GitHub の履歴に残るので、全体を調べる（SPEC 5.6）
        reject_secrets(&[("コミットメッセージ", &message)])?;

        let (state, committed_now) = self.commit_and_push(prep, &changes, &message)?;
        // 判断はコミットメッセージ（keep_both は判断ファイル）に残ったので、ローカルの記録を消す（OPEN_DECISIONS #4）
        self.conflicts().remove(&consumed)?;
        if group_token.is_some() {
            notes.push(
                "同じ group の後続の add / update / delete には、この結果の check_token を付けてください（公開ブランチが進むまで、確認済みとして扱います）".into(),
            );
        }
        if !committed_now {
            warnings.push("同じ内容のコミットが既にあるため、コミットは増やしていません".into());
        }
        if let Some(e) = &prep.fetch_error {
            warnings.push(format!("fetch に失敗しました: {e}"));
        }
        if !state.pushed {
            warnings.push(
                "push できませんでした（オフライン・認証切れ・権限なしなど）。コミットはローカルの自分のブランチにあります。同じ引数でもう一度呼ぶと push だけが進みます"
                    .into(),
            );
        }
        let backlinks: Vec<String> = prep
            .index
            .backlinks(path)
            .into_iter()
            .map(|d| d.path.clone())
            .collect();
        if op == "delete" && !backlinks.is_empty() {
            warnings.push(format!(
                "この文書を related に持つ文書が {} 件あり、マージされるとリンク切れになります。同じ group で related の付け替えを検討してください",
                backlinks.len()
            ));
        }
        notes.push(if state.pushed {
            format!(
                "利用者に「レビュー待ちです（ブランチ {}）。まだ正本ではありません」と伝えてください。pr_url から PR を作れます",
                prep.branch
            )
        } else {
            "利用者に「ローカルにコミットしましたが、まだ push できていません。まだ正本ではありません」と伝えてください".into()
        });
        Ok(WriteResult {
            status: "written",
            op,
            path: path.to_string(),
            branch: Some(prep.branch.clone()),
            blob: new_blob,
            state: Some(state),
            check_token: group_token,
            candidates: Vec::new(),
            similar: meta
                .map(|m| {
                    docs::similar(
                        &prep.index,
                        &m.title,
                        &m.tags,
                        &m.summary,
                        path,
                        SIMILAR_LIMIT,
                    )
                })
                .unwrap_or_default(),
            backlinks,
            warnings,
            next_step: Some(notes.join("\n")),
        })
    }

    fn unchanged(&self, op: &'static str, prep: &Prep, path: &str, blob: String) -> WriteResult {
        WriteResult {
            status: "unchanged",
            op,
            path: path.to_string(),
            branch: prep.tip.as_ref().map(|_| prep.branch.clone()),
            blob: Some(blob),
            state: None,
            check_token: None,
            candidates: Vec::new(),
            similar: Vec::new(),
            backlinks: Vec::new(),
            warnings: vec!["内容に変化がないため、書き込みませんでした".into()],
            next_step: None,
        }
    }

    fn tag_warnings(&self, index: &Index, tags: &[String]) -> Vec<String> {
        let existing = index.tags();
        tags.iter()
            .filter(|t| !existing.contains(t))
            .filter_map(|t| {
                rules::variant_of(t, &existing).map(|e| {
                    format!("タグ「{t}」は既存のタグ「{e}」と表記ゆれしています。既存のタグにそろえてください")
                })
            })
            .collect()
    }

    fn related_warnings(&self, index: &Index, related: &[String]) -> Vec<String> {
        related
            .iter()
            .filter(|r| index.get(r).is_none())
            .map(|r| format!("related の文書が公開ブランチにありません: {r}"))
            .collect()
    }

    /// `base` を確かめる（SPEC 5.3）。自分のブランチで変えた文書はその先頭と、それ以外はローカルの公開ブランチと比べる（OPEN_DECISIONS #20）。
    fn check_base(&self, prep: &Prep, path: &str, base: &str) -> Result<String> {
        let git = &self.cfg.git;
        let repo_path = self.cfg.repo_path(path);
        let on_branch = git.blob_oid(&prep.base, &repo_path);
        let on_public = git.blob_oid(&prep.public, &repo_path);
        let Some(current) = on_branch.clone() else {
            return Err(Error::new(
                Code::NotFound,
                format!("文書がありません: {path}（新しく作るなら add を使ってください）"),
            ));
        };
        let base = base.trim();
        if base.is_empty() {
            return Err(Error::invalid(
                "base は必須です。get で読んだときの blob を渡してください",
            ));
        }
        if base == current {
            return Ok(current);
        }
        let hint = if on_branch != on_public {
            format!(
                "この文書は自分のブランチ {} で変わっています。get の ref に {} を渡して読み直してください",
                prep.branch, prep.branch
            )
        } else {
            "公開ブランチで更新されています。get で読み直してから、もう一度行ってください".into()
        };
        Err(Error::new(
            Code::Conflict,
            format!(
                "文書が、読んだ後に変わっています（base が一致しません）。{hint}。path: {path} / 今の blob: {current}"
            ),
        ))
    }

    /// `from...to`（共通の祖先から `to`）で変わった、文書フォルダの中のファイルと、変わり方（`A` 追加・
    /// `D` 削除・`M` 変更など）。`changed_paths` と違って判断ファイルのフォルダは見ず、文書フォルダが
    /// リポジトリのルートのときはすべてのファイルを見る（名前の重なりは文書フォルダの中だけの話のため）。
    fn doc_changes(&self, from: &str, to: &str) -> Result<Vec<(char, String)>> {
        self.cfg
            .git
            .changes_since_merge_base(from, to, &self.cfg.docs_dir)
    }

    /// add の前に、大文字小文字（と Unicode の正規化）だけが違う名前が無いか確かめる。
    ///
    /// 大文字小文字を区別しないファイルシステム（Windows・macOS の既定）では、そうした文書は
    /// checkout で 1 つのファイル（フォルダなら 1 つのフォルダ）に重なる。同じパスの add と違って
    /// PR の衝突にもならないので、書く前に、マージ後の公開ブランチにありそうな名前と比べる。
    ///
    /// - 公開ブランチの今の名前: origin の公開ブランチがローカルより先にあれば（まだ sync していない）
    ///   そちらを使う（ローカルの古い綴りで、origin での改名に合わせた add を止めないため）。
    ///   そこに、このブランチでの変更（origin の公開ブランチとの共通の祖先から）を重ねる
    /// - 自分のほかの未マージのブランチ（別のマシンで push した分も）で追加したファイル
    ///
    /// 他のメンバーの未マージのブランチは、同じパスの add と同じく PR のレビューに任せる。
    /// 返り値は warnings（比べられずに飛ばした自分のブランチと、改名中の綴りに合わせて通したこと）。
    fn check_case_collision(&self, prep: &Prep, path: &str) -> Result<Vec<String>> {
        use std::collections::{BTreeMap, BTreeSet, HashSet};
        let git = &self.cfg.git;
        let docs_dir = &self.cfg.docs_dir;
        // 同じ文書が既に自分のブランチにある（オフラインの add の再実行で、push だけが残っている）なら比べない。
        // ここで止めると、コミット済みの文書を push できなくなるため
        if git
            .blob_oid(&prep.base, &self.cfg.repo_path(path))
            .is_some()
        {
            return Ok(Vec::new());
        }
        let doc_path = |p: &str| self.cfg.doc_id(p).map(str::to_string);
        let base: Vec<String> = git
            .ls_tree(&prep.base, docs_dir)?
            .into_iter()
            .map(|e| e.path)
            .collect();
        let newer = prep
            .origin_public
            .as_deref()
            .filter(|o| *o != prep.public && self.is_ancestor(&prep.public, o));
        let mut existing: Vec<(String, NameSource)> = Vec::new();
        match newer {
            None => existing.extend(
                base.iter()
                    .filter_map(|p| doc_path(p))
                    .map(|p| (p, NameSource::Base)),
            ),
            Some(o) => {
                // このブランチでの変更は、origin の公開ブランチとの共通の祖先から見る（別のマシンで新しい
                // origin の main から作ったブランチでも、その間に他のメンバーが変えた分を混ぜないため）。
                // 消したファイルは除き、追加・変更したファイル（origin で消されても、マージで残りうる）は足す
                let changes = if prep.base == prep.public {
                    Vec::new()
                } else {
                    self.doc_changes(o, &prep.base)?
                };
                let deleted: HashSet<&str> = changes
                    .iter()
                    .filter(|(st, _)| *st == 'D')
                    .map(|(_, p)| p.as_str())
                    .collect();
                let base: HashSet<String> = base.into_iter().collect();
                existing.extend(
                    git.ls_tree(o, docs_dir)?
                        .into_iter()
                        .filter(|e| !deleted.contains(e.path.as_str()))
                        .filter_map(|e| {
                            let source = if base.contains(&e.path) {
                                NameSource::Base
                            } else {
                                NameSource::OriginPublic
                            };
                            Some((doc_path(&e.path)?, source))
                        }),
                );
                existing.extend(
                    changes
                        .iter()
                        .filter(|(st, _)| *st != 'D')
                        .filter_map(|(_, p)| doc_path(p))
                        .map(|p| (p, NameSource::Base)),
                );
            }
        }
        let public_now = newer.unwrap_or(&prep.public);
        // 自分のほかのブランチが綴りを変える改名で消した、公開ブランチのファイル → そのブランチ（複数ありうる）
        let mut own_deleted: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut notes = Vec::new();
        for (name, tip, refs) in self.own_branch_tips(&prep.public)? {
            if name == prep.branch {
                continue;
            }
            // マージ済み（squash でも内容が公開ブランチと同じ）なら、prepare・status と同じく飛ばす。
            // 比べられないブランチ（公開ブランチの履歴が書き換わって共通の祖先が無いなど）は、
            // 飛ばして warnings で伝える。止めると、関係のない文書の add まで書けなくなるため
            let changes = match self.merged(&prep.public, prep.origin_public.as_deref(), &tip) {
                Ok(true) => continue,
                Ok(false) => self.doc_changes(public_now, &tip),
                Err(e) => Err(e),
            };
            let changes = match changes {
                Ok(c) => c,
                Err(e) => {
                    notes.push(format!(
                        "自分のブランチ {name} と、大文字小文字だけ違うパスかどうかを比べられませんでした（{}）",
                        e.message
                    ));
                    continue;
                }
            };
            let added: Vec<&str> = changes
                .iter()
                .filter(|(st, _)| *st == 'A')
                .map(|(_, p)| p.as_str())
                .collect();
            // 綴りを変える改名（消したファイルと、畳むと同じになるファイルを同じブランチで追加した。
            // フォルダの綴りを変えて移すなら、ファイル名が変わってもよい）なら、
            // 公開ブランチの古い綴りを除く（下）。ただ消しただけのブランチは、マージされないこともあるので、
            // 公開ブランチの綴りは比べたままにする
            for p in changes
                .iter()
                .filter(|(st, p)| *st == 'D' && added.iter().any(|a| is_spelling_move(p, a)))
                .filter_map(|(_, p)| doc_path(p))
            {
                own_deleted.entry(p).or_default().insert(name.clone());
            }
            existing.extend(added.iter().filter_map(|p| doc_path(p)).map(|p| {
                (
                    p,
                    NameSource::OwnBranch {
                        name: name.clone(),
                        refs,
                    },
                )
            }));
        }
        // 除かないと、新しい綴りは公開ブランチの古い綴りと、古い綴りはそのブランチの新しい綴りと重なって、
        // どちらの綴りでも書けなくなる。ただし改名の PR が取り下げられると重なるので、そのときは warnings で伝える
        let before_rename = existing.clone();
        existing.retain(|(p, s)| {
            matches!(s, NameSource::OwnBranch { .. }) || !own_deleted.contains_key(p)
        });
        let Some(hit) = case_collision(path, &existing) else {
            if let Some(old) = case_collision(path, &before_rename) {
                let branches: BTreeSet<&String> = own_deleted
                    .iter()
                    .filter(|(p, _)| {
                        **p == old.existing || p.starts_with(&format!("{}/", old.existing))
                    })
                    .flat_map(|(_, b)| b)
                    .collect();
                if !branches.is_empty() {
                    let names = branches
                        .iter()
                        .map(|b| b.as_str())
                        .collect::<Vec<_>>()
                        .join("、");
                    notes.push(format!(
                        "自分のブランチ {names} が {} の大文字小文字を変えている前提で書きます。そのブランチの PR を取り下げるなら、{path} も {} の綴りに合わせ直してください",
                        old.existing, old.existing
                    ));
                }
            }
            return Ok(notes);
        };
        let (place, update, stale) = match &hit.source {
            NameSource::Base => (
                String::new(),
                "そのパスで update を".to_string(),
                String::new(),
            ),
            NameSource::OriginPublic => (
                format!(
                    "{REMOTE} の {}（まだ sync していない分）に",
                    self.cfg.public_branch
                ),
                "sync で取り込んでから、そのパスで update を".to_string(),
                String::new(),
            ),
            NameSource::OwnBranch { name, refs } => (
                format!("自分の未マージのブランチ {name} に"),
                "そのパスで update を（group を付けて書いた文書なら同じ group を付けて）"
                    .to_string(),
                own_branch_hint(name, *refs),
            ),
        };
        if let Some((other, other_source)) = &hit.disagree
            && let (
                NameSource::OwnBranch {
                    name: a,
                    refs: a_refs,
                },
                NameSource::OwnBranch {
                    name: b,
                    refs: b_refs,
                },
            ) = (&hit.source, other_source)
        {
            let kind = if hit.folder { "フォルダ" } else { "パス" };
            let (whose, which, fix, hints) = if a == b {
                (
                    "自分の未マージのブランチの中で",
                    format!(
                        "ブランチ {a} に {} と {other} の両方があります",
                        hit.existing
                    ),
                    "そのブランチ",
                    own_branch_hint(a, *a_refs),
                )
            } else {
                (
                    "自分の未マージのブランチどうしで、",
                    format!(
                        "ブランチ {a} には {}、ブランチ {b} には {other} があります",
                        hit.existing
                    ),
                    "どちらかのブランチ",
                    format!(
                        "{}{}",
                        own_branch_hint(a, *a_refs),
                        own_branch_hint(b, *b_refs)
                    ),
                )
            };
            return Err(Error::new(
                Code::AlreadyExists,
                format!(
                    "{whose}大文字小文字だけが違う{kind}があり、食い違っています: {path}（{which}。{fix}を直すか消してから、もう一度 add してください{hints}）",
                ),
            ));
        }
        let message = if hit.folder {
            let fixed = fold_folders_to_existing(path, &existing, &hit);
            format!(
                "大文字小文字だけが違うフォルダ {}/ が{place}既にあります: {path}（Windows・macOS では同じフォルダになります。{fixed} のように、既にあるフォルダの綴りに合わせてください{stale}）",
                hit.existing
            )
        } else {
            format!(
                "大文字小文字だけが違うパスの文書が{place}既にあります: {path}（既にあるのは {}。Windows・macOS では同じファイルになります。書き換えるなら{update}、別の文書なら別の名前で add してください{stale}）",
                hit.existing
            )
        };
        Err(Error::new(Code::AlreadyExists, message))
    }

    // -----------------------------------------------------------------------
    // add / update / delete

    pub fn add_doc(&self, a: AddArgs) -> Result<WriteResult> {
        let path = a.path.trim().trim_start_matches('/').to_string();
        if path.is_empty() {
            return Err(Error::invalid(
                "path は必須です。文書フォルダからの相対パス（例: ops/oncall.md）にしてください",
            ));
        }
        paths::validate_writable_doc_path(&path)?;
        let meta = Meta {
            title: a.title.trim().to_string(),
            tags: rules::normalize_tags(&a.tags),
            summary: a.summary.trim().to_string(),
            status: a
                .status
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            related: clean_list(a.related),
            sources: clean_list(a.sources),
        };
        validate_meta(&meta)?;
        let content = frontmatter::compose(&frontmatter::build_mapping(&meta, None), &a.body)
            .map_err(Error::internal)?;
        reject_secrets(&[
            ("文書", &content),
            ("reason", a.reason.as_deref().unwrap_or("")),
        ])?;

        let prep = self.prepare(&path, a.group.as_deref())?;
        let repo_path = self.cfg.repo_path(&path);
        let new_blob = self.cfg.git.hash_object(content.as_bytes(), false)?;
        match self.cfg.git.blob_oid(&prep.base, &repo_path) {
            // 同じ内容が既に自分のブランチにある（オフラインの add の再実行）。push だけを進める
            Some(b) if b == new_blob && prep.tip.is_some() => {}
            Some(_) => {
                return Err(Error::new(
                    Code::AlreadyExists,
                    format!(
                        "同じパスの文書が既にあります: {path}（書き換えるなら update を使ってください）"
                    ),
                ));
            }
            None => {}
        }
        let case_notes = self.check_case_collision(&prep, &path)?;

        let mut warnings = self.related_warnings(&prep.index, &meta.related);
        warnings.extend(self.tag_warnings(&prep.index, &meta.tags));
        warnings.extend(case_notes);
        if a.body.trim().is_empty() {
            warnings.push("本文が空です".into());
        }
        let candidates = self.candidates(&prep, &path, Some(&meta), false)?;
        let fingerprint = short_fingerprint("add", &path, &content);
        let gate = self.gate(
            "add",
            &path,
            &fingerprint,
            candidates,
            a.check_token.as_deref(),
            &a.review,
            a.group.as_deref(),
            &prep.public,
        )?;
        if let Gate::Review(r) = gate {
            return Ok(*r);
        }
        self.finish(
            "add",
            &prep,
            &path,
            Some(&content),
            None,
            Some(&meta),
            a.reason.as_deref(),
            gate,
            warnings,
        )
    }

    pub fn update_doc(&self, a: UpdateArgs) -> Result<WriteResult> {
        let path = a.path.trim().to_string();
        paths::validate_updatable_doc_path(&path)?;
        let prep = self.prepare(&path, a.group.as_deref())?;
        let current_blob = self.check_base(&prep, &path, &a.base)?;
        let current = self
            .cfg
            .git
            .read_blobs(std::slice::from_ref(&current_blob))?
            .remove(&current_blob)
            .ok_or_else(|| Error::internal(format!("文書を読めません: {path}")))?;
        let current = String::from_utf8_lossy(&current).into_owned();
        let stem = paths::doc_stem(&path).to_string();
        let parsed = frontmatter::parse(&current, &stem);
        let m = parsed.meta;
        let meta = Meta {
            title: a.title.map(|t| t.trim().to_string()).unwrap_or(m.title),
            tags: rules::normalize_tags(&a.tags.unwrap_or(m.tags)),
            summary: a.summary.map(|s| s.trim().to_string()).unwrap_or(m.summary),
            status: match a.status {
                Some(s) => Some(s.trim().to_string()).filter(|s| !s.is_empty()),
                None => m.status,
            },
            related: clean_list(a.related.unwrap_or(m.related)),
            sources: clean_list(a.sources.unwrap_or(m.sources)),
        };
        validate_meta(&meta)?;
        let body = a.body.unwrap_or(parsed.body);
        let content =
            frontmatter::compose(&frontmatter::build_mapping(&meta, Some(&parsed.raw)), &body)
                .map_err(Error::internal)?;
        if content == current {
            return Ok(self.unchanged("update", &prep, &path, current_blob));
        }
        reject_secrets(&[
            ("文書", &content),
            ("reason", a.reason.as_deref().unwrap_or("")),
        ])?;

        let mut warnings = self.related_warnings(&prep.index, &meta.related);
        warnings.extend(self.tag_warnings(&prep.index, &meta.tags));
        let candidates = self.candidates(&prep, &path, Some(&meta), true)?;
        let fingerprint = short_fingerprint("update", &path, &content);
        let gate = self.gate(
            "update",
            &path,
            &fingerprint,
            candidates,
            a.check_token.as_deref(),
            &a.review,
            a.group.as_deref(),
            &prep.public,
        )?;
        if let Gate::Review(r) = gate {
            return Ok(*r);
        }
        self.finish(
            "update",
            &prep,
            &path,
            Some(&content),
            Some(&current_blob),
            Some(&meta),
            a.reason.as_deref(),
            gate,
            warnings,
        )
    }

    pub fn delete_doc(&self, a: DeleteArgs) -> Result<WriteResult> {
        let path = a.path.trim().to_string();
        paths::validate_doc_path(&path)?;
        reject_secrets(&[("reason", a.reason.as_deref().unwrap_or(""))])?;
        let prep = self.prepare(&path, a.group.as_deref())?;
        let current_blob = self.check_base(&prep, &path, &a.base)?;
        let candidates = self.candidates(&prep, &path, None, true)?;
        let fingerprint = short_fingerprint("delete", &path, &current_blob);
        let gate = self.gate(
            "delete",
            &path,
            &fingerprint,
            candidates,
            a.check_token.as_deref(),
            &a.review,
            a.group.as_deref(),
            &prep.public,
        )?;
        if let Gate::Review(r) = gate {
            return Ok(*r);
        }
        self.finish(
            "delete",
            &prep,
            &path,
            None,
            Some(&current_blob),
            None,
            a.reason.as_deref(),
            gate,
            Vec::new(),
        )
    }
}

fn token_hash(input: &str) -> String {
    Sha256::digest(input.as_bytes())
        .iter()
        .take(12)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn short_fingerprint(op: &str, path: &str, content: &str) -> String {
    Sha256::digest(format!("{op}\n{path}\n{content}").as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 大文字小文字を区別しないファイルシステムで同じ名前になるかを比べるための形。
///
/// Windows（NTFS）では `A` と `a`、`Ä` と `ä` が同じ名前になり、macOS の APFS（既定）は Unicode の
/// 大文字小文字の畳み込みに加えて正規化の違い（NFC と NFD）も同一視する。
/// どちらかで重なるものを拾えるよう、NFC にしてから 1 文字ずつ大文字にして小文字に戻す（単純な畳み込みの近似）。
/// そのため `ı` と `I`、`ς` と `σ`、`K`（ケルビン）と `k` のように NTFS では別の名前になるものも同じとみなし、
/// 安全側に倒して断る。`ß` と `ss` のように文字数が変わる対応は、どちらも同一視しないので畳まない。
fn fs_fold(s: &str) -> String {
    // 対応が 1 文字になるときだけ使う（単純な対応の近似）
    fn single(mut mapped: impl Iterator<Item = char>, c: char) -> char {
        match (mapped.next(), mapped.next()) {
            (Some(x), None) => x,
            _ => c,
        }
    }
    let folded: String = s
        .nfc()
        .map(|c| {
            let upper = single(c.to_uppercase(), c);
            single(upper.to_lowercase(), upper)
        })
        .collect();
    folded.nfc().collect()
}

/// 消したパスから足したパスへの移し替えが、綴りを変える改名か。パス全体が畳むと同じになるか、
/// フォルダの名前が畳むと同じで綴りだけ違う（ファイル名は変わってもよい）とき。
fn is_spelling_move(deleted: &str, added: &str) -> bool {
    let folders = |p: &str| -> Vec<String> {
        p.match_indices('/')
            .map(|(i, _)| p[..i].to_string())
            .collect()
    };
    let added_folders = folders(added);
    fs_fold(deleted) == fs_fold(added)
        || folders(deleted).iter().any(|d| {
            added_folders
                .iter()
                .any(|a| a != d && fs_fold(a) == fs_fold(d))
        })
}

/// 取り下げて要らないブランチは、消さない限り残り続けるので、消す場所を添える。
/// origin のブランチは他の人のものでありうる（利用者名の slug が重なる場合）ので、
/// 消すコマンドは示さず、自分のものか確かめてから消すよう伝える。
fn own_branch_hint(name: &str, refs: OwnRefs) -> String {
    let mut hint = String::new();
    if refs.local {
        hint.push_str(&format!(
            "。取り下げて要らないブランチなら、ローカルのブランチを git branch -D {name} で消してください"
        ));
    }
    if refs.remote {
        hint.push_str(&format!(
            "。{REMOTE} にもブランチ {name} があります。取り下げた自分の PR のブランチなら、GitHub でそのブランチも消してください"
        ));
    }
    hint
}

/// フォルダの綴りが重なったときの直し方の案。深いフォルダも既にある綴りに合わせないと、
/// 案に従って書き直したパスが、もう一度別の階層で断られる。
fn fold_folders_to_existing(
    path: &str,
    existing: &[(String, NameSource)],
    hit: &CaseCollision,
) -> String {
    let mut fixed = format!("{}{}", hit.existing, &path[hit.requested.len()..]);
    for _ in 0..path.matches('/').count() {
        match case_collision(&fixed, existing) {
            Some(next) if next.folder => {
                fixed = format!("{}{}", next.existing, &fixed[next.requested.len()..]);
            }
            _ => break,
        }
    }
    fixed
}

/// `case_collision` で見つかった、重なる既存の名前。
#[derive(Debug, PartialEq, Eq)]
struct CaseCollision {
    /// 書こうとしたパスのうち、重なった部分（ファイルならパス全体、フォルダならその先頭からの部分）
    requested: String,
    /// 既にある綴り（フォルダなら末尾の `/` を除いたもの）
    existing: String,
    /// フォルダの名前が重なったか（false ならファイル）
    folder: bool,
    source: NameSource,
    /// 自分のブランチが、`existing` と違う綴りでも追加しているとき、その綴りとブランチ
    /// （自分のブランチの中、またはブランチどうしで綴りが食い違っている）
    disagree: Option<(String, NameSource)>,
}

/// `case_collision` に渡す既存の名前を、どこで見つけたか。
#[derive(Debug, Clone, PartialEq, Eq)]
enum NameSource {
    /// 書く先の基準（ローカルの公開ブランチ＋このブランチ）
    Base,
    /// origin の公開ブランチ（まだ sync していない分）
    OriginPublic,
    /// 自分のほかの未マージのブランチ（`refs` はエラーで消し方を案内するため）
    OwnBranch { name: String, refs: OwnRefs },
}

/// 自分のブランチが、ローカルと origin のどちらにあるか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OwnRefs {
    local: bool,
    remote: bool,
}

/// `path` が、`existing`（パスと、見つけた場所）のどれかと、綴りは違うのに `fs_fold` で同じになるか。
/// ファイルの全体を先に比べ、次にフォルダを浅い順に比べる。
///
/// 公開ブランチ（`Base`・`OriginPublic`）に同じ綴りが既にあれば、ほかの綴りが公開ブランチや自分の
/// ブランチにあっても重ならないとみなす。そうしないと、公開ブランチと自分のブランチの綴りが食い違うとき、
/// どちらの綴りで書いてももう一方を案内されて行き詰まる。綴りを変える改名は、呼び出し側が改名前の
/// 綴りを `existing` から除くので、ここでは公開ブランチの綴りとして残らない。
/// 公開ブランチに無い綴りを自分のブランチが追加していれば、マージで新しく入るので重なるとみなす。
fn case_collision(path: &str, existing: &[(String, NameSource)]) -> Option<CaseCollision> {
    use std::collections::{HashMap, HashSet};
    let mut public_exact: HashSet<&str> = HashSet::new();
    let mut folded: HashMap<String, Vec<(&str, bool, &NameSource)>> = HashMap::new();
    for (p, source) in existing {
        let names = p
            .match_indices('/')
            .map(|(i, _)| (&p[..i], true))
            .chain(std::iter::once((p.as_str(), false)));
        for (name, folder) in names {
            if !matches!(source, NameSource::OwnBranch { .. }) {
                public_exact.insert(name);
            }
            let found = folded.entry(fs_fold(name)).or_default();
            if found.iter().all(|(n, _, s)| *n != name || *s != source) {
                found.push((name, folder, source));
            }
        }
    }
    let file = std::iter::once(path);
    let folders = path.match_indices('/').map(|(i, _)| &path[..i]);
    file.chain(folders).find_map(|name| {
        if public_exact.contains(name) {
            return None;
        }
        let same: &Vec<_> = folded.get(&fs_fold(name))?;
        let others: Vec<_> = same.iter().filter(|(n, _, _)| *n != name).collect();
        // 自分のブランチの綴りでも、公開ブランチに既にある綴りなら新しくは入らない
        let own = |n: &str, s: &NameSource| {
            matches!(s, NameSource::OwnBranch { .. }) && !public_exact.contains(n)
        };
        // 公開ブランチの綴りがあれば、そちらを案内する。自分のブランチの綴りを案内すると、
        // その綴りでは公開ブランチの綴りを案内されて、行き来してしまう
        let public = others
            .iter()
            .find(|(_, _, s)| !matches!(s, NameSource::OwnBranch { .. }));
        let own_found = if public.is_some() {
            None
        } else {
            others.iter().find(|(n, _, s)| own(n, s))
        };
        let (found, folder, source) = match public.or(own_found) {
            Some(o) => *o,
            None => *others.first()?,
        };
        // 自分のブランチの中で綴りが食い違っていると、どちらの綴りを案内しても書こうとした綴りか
        // 案内した綴りのどちらかと重なる。同じブランチの中でも起きる
        let disagree = own_found.and_then(|(found_name, _, _)| {
            same.iter()
                .find(|(n, _, s)| own(n, s) && n != found_name)
                .map(|(n, _, s)| (n.to_string(), (*s).clone()))
        });
        Some(CaseCollision {
            requested: name.to_string(),
            existing: found.to_string(),
            folder: *folder,
            source: (*source).clone(),
            disagree,
        })
    })
}

/// fetch で覚えた origin の名前空間を置くファイル（状態のフォルダの中）
const ORIGIN_NAMESPACES_FILE: &str = "origin-namespaces";

/// FETCH_HEAD（`<oid>\t<not-for-merge>\tbranch '<名前>' of <URL>`）から、書き込みブランチの
/// 名前（`docs+/` より後ろ。`Moto/x` など）を取り出す。
fn fetch_head_branches(fetch_head: &str) -> Vec<String> {
    fetch_head
        .lines()
        .filter_map(|l| l.splitn(3, '\t').nth(2))
        .filter_map(|d| d.strip_prefix("branch '"))
        .filter_map(|d| d.rsplit_once("' of ").map(|(name, _)| name))
        .filter_map(|name| name.strip_prefix("docs+/"))
        .map(str::to_string)
        .collect()
}

/// 書き込みブランチの名前（`Moto/x`）から名前空間（`Moto`）を取り出す。並べて重複を除く。
fn namespaces_of(branches: &[String]) -> Vec<String> {
    let mut names: Vec<String> = branches
        .iter()
        .filter_map(|b| b.split('/').next())
        .map(str::to_string)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// 書き込みブランチの名前（`docs+/` より後ろ。`Moto/x` など）の名前空間のうち、`part`
/// （`user_namespace_part`）と大文字小文字だけが違うものを返す。`part` は `escape_ref_part` の結果と
/// 16 進のハッシュだけでできていて ASCII だけなので、ASCII の大文字小文字で比べる。
fn case_variant_namespaces<'a>(part: &str, names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut found: Vec<String> = names
        .filter_map(|rest| rest.split('/').next())
        .filter(|ns| *ns != part && ns.eq_ignore_ascii_case(part))
        .map(str::to_string)
        .collect();
    found.sort();
    found.dedup();
    found
}

impl crate::git::Git {
    /// 入力を渡して実行し、出力を文字列にする。
    pub(crate) fn text_with_input(&self, args: &[&str], input: &[u8]) -> Result<String> {
        Ok(
            String::from_utf8_lossy(&self.run_with(args, Some(input), &[] as &[(&str, &OsStr)])?)
                .trim()
                .to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Overrides;
    use crate::conflict::Decision;
    use crate::git::testutil::{TestRepo, git};

    fn open(repo: &TestRepo) -> DocsPlus {
        DocsPlus::open(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: None,
        })
        .unwrap()
    }

    fn doc(title: &str, tags: &str, summary: &str, body: &str) -> String {
        format!("---\ntitle: {title}\ntags: [{tags}]\nsummary: {summary}\n---\n{body}\n")
    }

    fn add(path: &str, title: &str) -> AddArgs {
        AddArgs {
            path: path.into(),
            title: title.into(),
            tags: vec!["ops".into()],
            summary: format!("{title}の要約"),
            body: "本文".into(),
            reason: Some("テスト".into()),
            ..Default::default()
        }
    }

    fn ok_all(r: &WriteResult) -> Vec<Verdict> {
        r.candidates
            .iter()
            .map(|c| Verdict {
                path: c.path.clone(),
                verdict: VerdictKind::Ok,
                conflict_id: None,
            })
            .collect()
    }

    fn origin_file(repo: &TestRepo, branch: &str, path: &str) -> Option<String> {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo.origin)
            .args(["show", &format!("{branch}:{path}")])
            .output()
            .unwrap();
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    #[test]
    fn changed_paths_treats_brackets_in_docs_dir_literally() {
        // `d[1]` を glob として読むと、文書フォルダの外の `d1` も当たる（#105）
        let repo = TestRepo::new();
        git(&repo.clone, &["switch", "-q", "-c", "br"]);
        std::fs::create_dir_all(repo.clone.join("d[1]")).unwrap();
        std::fs::write(repo.clone.join("d1"), "外のファイル\n").unwrap();
        std::fs::write(repo.clone.join("d[1]/y.md"), "文書\n").unwrap();
        git(&repo.clone, &["add", "-A"]);
        git(&repo.clone, &["commit", "-q", "-m", "br"]);
        let dp = DocsPlus::open(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: Some("d[1]".into()),
        })
        .unwrap();
        assert_eq!(dp.changed_paths("main", "br").unwrap(), ["d[1]/y.md"]);
    }

    fn base_repo() -> TestRepo {
        let repo = TestRepo::new();
        repo.commit_files(
            &[(
                "documents/ops/oncall.md",
                &doc("当番の手順", "ops", "夜間の当番", "夜間は電話する"),
            )],
            "docs",
        );
        repo
    }

    #[test]
    fn acquire_within_times_out_then_succeeds_after_release() {
        let dir = tempfile::tempdir().unwrap();
        let held = WriteLock::acquire_within(dir.path(), Duration::from_millis(100))
            .unwrap()
            .expect("最初は取れる");
        let start = Instant::now();
        let second = WriteLock::acquire_within(dir.path(), Duration::from_millis(300)).unwrap();
        assert!(second.is_none());
        assert!(start.elapsed() >= Duration::from_millis(300));
        drop(held);
        assert!(
            WriteLock::acquire_within(dir.path(), Duration::from_millis(100))
                .unwrap()
                .is_some()
        );
    }

    /// 読み取り専用のディレクトリでは、ロック待ちにせず権限エラーをすぐ返す（Windows 以外）。
    #[cfg(unix)]
    #[test]
    fn acquire_within_returns_permission_error_without_waiting() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
        // root では読み取り専用でも書けるので、確かめられない
        if std::fs::File::create(dir.path().join("probe")).is_ok() {
            return;
        }
        let start = Instant::now();
        let r = WriteLock::acquire_within(dir.path(), Duration::from_secs(5));
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(r.is_err());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn names_are_safe_and_stable() {
        assert_eq!(user_namespace("Moto Chi/寺"), "docs+/Moto-Chi-6d9832");
        assert_eq!(user_namespace("寺"), "docs+/user-28fa7a");
        assert_eq!(user_namespace("Taro Yamada"), "docs+/Taro-Yamada");
        // 記録のファイル名に使う slug は変えない
        assert_eq!(user_slug("Moto Chi/寺"), "Moto-Chi");
        assert_eq!(user_slug("寺"), "user");
        let a = branch_name("moto", "ops/oncall.md", None);
        assert!(a.starts_with("docs+/moto/ops-oncall-"), "{a}");
        assert_eq!(a, branch_name("moto", "ops/oncall.md", None));
        assert_ne!(
            branch_name("moto", "決済.md", None),
            branch_name("moto", "返金.md", None)
        );
        assert!(branch_name("moto", "x.md", Some("決済の整理")).starts_with("docs+/moto/g-"));
        assert_eq!(
            pr_url("git@github.com:org/repo.git", "main", "docs+/moto/a-1").unwrap(),
            "https://github.com/org/repo/compare/main...docs%2B/moto/a-1?expand=1"
        );
        assert!(pr_url("https://github.com/org/repo", "main", "b").is_some());
        assert!(pr_url("/tmp/origin.git", "main", "b").is_none());
    }

    #[test]
    fn avoid_windows_reserved_appends_underscore_after_reserved_base() {
        assert_eq!(avoid_windows_reserved("con"), "con_");
        assert_eq!(avoid_windows_reserved("CON"), "CON_");
        assert_eq!(avoid_windows_reserved("Aux.Team"), "Aux_.Team");
        assert_eq!(avoid_windows_reserved("aux.v2-abc123"), "aux_.v2-abc123");
        assert_eq!(avoid_windows_reserved("lpt9.a.b"), "lpt9_.a.b");
        assert_eq!(avoid_windows_reserved("con_"), "con_");
        assert_eq!(avoid_windows_reserved("conx"), "conx");
        // COM0 は Microsoft の文書が予約名とするので、文書のパスと同じく避ける（#99）
        assert_eq!(avoid_windows_reserved("com0"), "com0_");
        assert_eq!(avoid_windows_reserved(""), "");
    }

    #[test]
    fn names_avoid_windows_reserved_parts() {
        assert_eq!(user_slug("con"), "con_");
        assert_eq!(user_slug("NUL"), "NUL_");
        assert_eq!(user_namespace("con"), "docs+/con_");
        assert_eq!(user_namespace("Aux.Team"), "docs+/Aux_.Team");
        // 上付き数字は ASCII ではないので落ち、予約名にならない
        assert_eq!(user_slug("COM\u{b9}"), "COM");
        assert_eq!(user_namespace("COM\u{b9}"), "docs+/COM-844eb8");
        // 残りが予約名になる名前は、予約名を避けてからハッシュを付ける
        assert_eq!(user_namespace("con寺"), "docs+/con_-cf4b34");
        assert_eq!(user_slug("conx"), "conx");
        let b = branch_name("moto", "aux.v2.md", None);
        assert!(b.starts_with("docs+/moto/aux_.v2-"), "{b}");
        // ハッシュが `-` でつながる `con-<hash>` は予約名ではないので変えない
        let b = branch_name("con", "con.md", None);
        assert!(b.starts_with("docs+/con_/con-"), "{b}");
        assert!(branch_name("nul", "x.md", Some("aux")).starts_with("docs+/nul_/g-aux-"));
    }

    #[test]
    fn non_ascii_user_names_get_distinct_namespaces() {
        assert_eq!(user_namespace("田中"), "docs+/user-180649");
        assert_eq!(user_namespace("佐藤"), "docs+/user-37585d");
        assert_eq!(user_namespace("山田 taro"), "docs+/taro-538406");
        assert_eq!(user_namespace("佐藤 taro"), "docs+/taro-389df9");
        assert_ne!(user_namespace("田中"), user_namespace("佐藤"));
        assert_ne!(user_namespace("山田 taro"), user_namespace("佐藤 taro"));
        assert_eq!(user_namespace("田中"), user_namespace("田中"));
        // 記号だけの名前は slug が空になるので `user`。ASCII だけなら今までと同じ
        assert_eq!(user_namespace("！？"), "docs+/user-06e416");
        assert_eq!(user_namespace("..."), "docs+/user");
        // 濁点が分かれた形（NFD）でも、同じ人は同じ名前空間
        assert_eq!(user_namespace("が"), "docs+/user-e3b219");
        assert_eq!(user_namespace("か\u{3099}"), "docs+/user-e3b219");
    }

    /// 合成形と分解形で slug が変わらない（`é` は slug で落ちるが `e` + 結合文字は `e` が残る、を避ける）
    #[test]
    fn nfd_and_nfc_user_names_share_namespace() {
        assert_eq!(user_namespace("Jose\u{301}"), user_namespace("José"));
        assert!(user_namespace("José").starts_with("docs+/Jos-"));
        assert_eq!(user_namespace("か\u{3099}"), user_namespace("が"));
        // 記録のファイル名の slug は NFC にそろえない
        assert_eq!(user_slug("Moto Chi/寺"), "Moto-Chi");
    }

    #[test]
    fn non_ascii_namespaces_are_valid_ref_names() {
        let repo = base_repo();
        for user in [
            "田中",
            "山田 taro",
            "！？",
            "COM\u{b9}",
            "con寺",
            "か\u{3099}",
        ] {
            let b = branch_name(user, "spec/new.md", None);
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo.clone)
                .args(["check-ref-format", &format!("refs/heads/{b}")])
                .output()
                .unwrap();
            assert!(out.status.success(), "{b}");
        }
    }

    /// 利用者名が Windows の予約名でも、自分のブランチに書ける（#66。Windows ではブランチを作れずに失敗していた）
    #[test]
    fn add_with_windows_reserved_user_writes_own_branch() {
        let repo = base_repo();
        git(&repo.clone, &["config", "user.name", "con"]);
        let dp = open(&repo);
        let mut a = add("spec/new.md", "決済の仕様");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        let r = dp.add_doc(a).unwrap();
        assert_eq!(r.status, "written", "{r:#?}");
        let state = r.state.unwrap();
        assert!(state.committed && state.pushed, "{state:?}");
        let branch = r.branch.unwrap();
        assert!(branch.starts_with("docs+/con_/spec-new-"), "{branch}");
        assert!(origin_file(&repo, &branch, "documents/spec/new.md").is_some());
        // 自分のブランチとして数える
        let (status, _) = dp.status().unwrap();
        assert_eq!(status.my_branches.pushed, 1);
    }

    #[test]
    fn add_without_candidates_commits_to_own_branch_and_pushes() {
        let repo = base_repo();
        let head_before = git(&repo.clone, &["rev-parse", "HEAD"]);
        let dp = open(&repo);
        let mut a = add("spec/new.md", "決済の仕様");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        let r = dp.add_doc(a).unwrap();
        assert_eq!(r.status, "written", "{r:#?}");
        let state = r.state.unwrap();
        assert!(state.committed && state.pushed);
        assert_eq!(state.stage, "pushed");
        let branch = r.branch.unwrap();
        assert!(branch.starts_with("docs+/Test-User/spec-new-"));
        let content = origin_file(&repo, &branch, "documents/spec/new.md").unwrap();
        assert!(content.contains("title: 決済の仕様"));

        // 作業ツリーと今いるブランチには触らない
        assert_eq!(git(&repo.clone, &["rev-parse", "HEAD"]), head_before);
        assert_eq!(git(&repo.clone, &["branch", "--show-current"]), "main");
        assert_eq!(git(&repo.clone, &["status", "--porcelain"]), "");
        assert!(!repo.clone.join("documents/spec/new.md").exists());

        // 同じパスに2回目の add はできない（別の内容）
        let mut again = add("spec/new.md", "別の内容");
        again.tags = vec!["api".into()];
        assert_eq!(dp.add_doc(again).unwrap_err().code, Code::AlreadyExists);

        let (status, as_of) = dp.status().unwrap();
        assert_eq!(status.my_branches.pushed, 1);
        assert_eq!(as_of.fetch_status, "ok");
    }

    #[test]
    fn fs_fold_matches_case_insensitive_file_systems() {
        let same = |a: &str, b: &str| fs_fold(a) == fs_fold(b);
        assert!(same("OPS/A.md", "ops/a.md"));
        assert!(same("\u{c4}.md", "\u{e4}.md")); // Ä と ä（ASCII 以外も同一視する）
        assert!(same("caf\u{e9}.md", "CAFE\u{301}.md")); // NFC と NFD（APFS）
        // NTFS では別の名前になるが、APFS の畳み込みに合わせて安全側に同じとみなすもの
        assert!(same("\u{131}.md", "I.md")); // ı と I
        assert!(same("\u{3c2}.md", "\u{3a3}.md")); // ς と Σ
        assert!(same("\u{212a}.md", "k.md")); // ケルビン記号と k
        // 同一視しないもの
        assert!(!same("stra\u{df}e.md", "strasse.md")); // ß と ss
        assert!(!same("a.md", "b.md"));
        assert!(!same("ops/a.md", "opsa.md"));
    }

    /// Windows の実際のファイルシステムで、`fs_fold` が同じとみなす綴りが 1 つのファイルになり、
    /// 同一視しない綴りが別のファイルになること（`fs_fold` の前提を実物で確かめる）
    #[cfg(windows)]
    #[test]
    fn fs_fold_agrees_with_windows_file_system() {
        // 組ごとに空のフォルダで、片方だけを作ってもう片方の名前で見えるかを見る
        let collides = |a: &str, b: &str| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join(a), "x").unwrap();
            dir.path().join(b).exists()
        };
        for (a, b) in [("A.md", "a.md"), ("\u{c4}.md", "\u{e4}.md")] {
            assert!(fs_fold(a) == fs_fold(b) && collides(a, b), "{a} {b}");
        }
        for (a, b) in [("stra\u{df}e.md", "strasse.md"), ("a.md", "b.md")] {
            assert!(fs_fold(a) != fs_fold(b) && !collides(a, b), "{a} {b}");
        }
    }

    #[test]
    fn case_collision_finds_file_then_folder_and_ignores_exact_names() {
        let ex = |paths: &[&str]| -> Vec<(String, NameSource)> {
            paths
                .iter()
                .map(|p| (p.to_string(), NameSource::Base))
                .collect()
        };
        let existing = ex(&["ops/oncall.md", "spec/pay.md"]);
        // 同じ綴りは重ならない（ほかの重複チェックに任せる）
        assert_eq!(case_collision("ops/oncall.md", &existing), None);
        assert_eq!(case_collision("ops/new.md", &existing), None);
        assert_eq!(case_collision("new.md", &existing), None);
        // ファイル全体を先に比べる
        let hit = case_collision("OPS/ONCALL.md", &existing).unwrap();
        assert_eq!(
            hit,
            CaseCollision {
                requested: "OPS/ONCALL.md".into(),
                existing: "ops/oncall.md".into(),
                folder: false,
                source: NameSource::Base,
                disagree: None,
            }
        );
        // フォルダだけが違う（深いフォルダも見る）
        let hit = case_collision("Spec/a/b.md", &existing).unwrap();
        assert_eq!(
            (hit.requested.as_str(), hit.existing.as_str(), hit.folder),
            ("Spec", "spec", true)
        );
        let existing = ex(&["ops/night/oncall.md"]);
        let hit = case_collision("ops/Night/x.md", &existing).unwrap();
        assert_eq!(
            (hit.requested.as_str(), hit.existing.as_str(), hit.folder),
            ("ops/Night", "ops/night", true)
        );
        // 綴りの長さ（バイト数）が違っても、書こうとした側の重なった部分を返す
        let existing = ex(&["\u{131}/a.md"]);
        let hit = case_collision("I/b.md", &existing).unwrap();
        assert_eq!(
            (hit.requested.as_str(), hit.existing.as_str()),
            ("I", "\u{131}")
        );
        // 既に両方の綴りがある（公開ブランチが既に重なっている）なら、どちらの綴りでも書ける
        let existing = ex(&["Ops/a.md", "ops/b.md"]);
        assert_eq!(case_collision("ops/c.md", &existing), None);
        assert_eq!(case_collision("Ops/c.md", &existing), None);
        assert!(case_collision("OPS/c.md", &existing).is_some());
        // 自分のほかのブランチが追加した違う綴り（フォルダの改名など）は、公開ブランチに同じ綴りがあっても重なる
        let renamed = NameSource::OwnBranch {
            name: "docs+/u/g-rename-1".into(),
            refs: OwnRefs {
                local: true,
                remote: true,
            },
        };
        let existing = vec![
            ("ops/oncall.md".to_string(), NameSource::Base),
            ("Ops/oncall.md".to_string(), renamed.clone()),
        ];
        let hit = case_collision("OPS/new.md", &existing).unwrap();
        assert_eq!(
            (hit.existing.as_str(), hit.folder, hit.source),
            ("ops", true, NameSource::Base)
        );
        // 公開ブランチにある綴りは、自分のブランチが違う綴りを追加していても書ける（行き来しない）
        assert_eq!(case_collision("ops/new.md", &existing), None);
        // 公開ブランチに無いなら、自分のブランチの綴りと重なる
        let only_own = vec![("Ops/oncall.md".to_string(), renamed.clone())];
        let hit = case_collision("ops/new.md", &only_own).unwrap();
        assert_eq!(
            (hit.existing.as_str(), hit.folder, hit.source, hit.disagree),
            ("Ops", true, renamed.clone(), None)
        );
        // 自分の別のブランチどうしで綴りが食い違っているときは、どちらの綴りも案内せず食い違いを伝える
        let other = NameSource::OwnBranch {
            name: "docs+/u/spec-b-1".into(),
            refs: OwnRefs {
                local: true,
                remote: false,
            },
        };
        let existing = vec![
            ("Spec/a.md".to_string(), renamed.clone()),
            ("spec/b.md".to_string(), other.clone()),
        ];
        for requested in ["spec/c.md", "Spec/c.md", "SPEC/c.md"] {
            let hit = case_collision(requested, &existing).unwrap();
            assert!(hit.disagree.is_some(), "{requested}: {hit:?}");
        }
        // 自分のブランチの綴りが既に公開ブランチにあるなら、新しくは入らないので重ならない
        let existing = vec![
            ("Ops/a.md".to_string(), NameSource::Base),
            ("ops/b.md".to_string(), NameSource::Base),
            ("Ops/c.md".to_string(), renamed.clone()),
        ];
        assert_eq!(case_collision("ops/d.md", &existing), None);
        let own = NameSource::OwnBranch {
            name: "docs+/u/spec-new-1".into(),
            refs: OwnRefs {
                local: true,
                remote: false,
            },
        };
        let existing = vec![("spec/new.md".to_string(), own.clone())];
        let hit = case_collision("spec/NEW.md", &existing).unwrap();
        assert_eq!(hit.source, own);
    }

    /// 大文字小文字だけ違うパスは、Windows・macOS の checkout で 1 つのファイルに重なるので add で断る
    #[test]
    fn add_rejects_path_differing_only_in_case_from_public_doc() {
        let repo = base_repo();
        let dp = open(&repo);
        for path in [
            "OPS/ONCALL.md",
            "ops/Oncall.md",
            "OPS/oncall.md",
            "ops/oncall.MD",
        ] {
            let e = dp.add_doc(add(path, "別の文書")).unwrap_err();
            assert_eq!(e.code, Code::AlreadyExists, "{path}: {e:?}");
            assert_eq!(
                e.message,
                format!(
                    "大文字小文字だけが違うパスの文書が既にあります: {path}（既にあるのは ops/oncall.md。Windows・macOS では同じファイルになります。書き換えるならそのパスで update を、別の文書なら別の名前で add してください）"
                )
            );
        }
        // フォルダの大文字小文字だけが違うのも、Windows・macOS では同じフォルダに混ざるので断る
        let e = dp.add_doc(add("OPS/new.md", "新しい手順")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
        assert_eq!(
            e.message,
            "大文字小文字だけが違うフォルダ ops/ が既にあります: OPS/new.md（Windows・macOS では同じフォルダになります。ops/new.md のように、既にあるフォルダの綴りに合わせてください）"
        );
        // 何も書いていない
        assert_eq!(dp.status().unwrap().0.my_branches.pushed, 0);
        // 既存と同じ綴りのフォルダなら書ける
        let mut a = add("ops/new.md", "新しい手順");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        assert!(dp.add_doc(a).is_ok());
    }

    /// 自分の未マージの書き込みブランチで追加した文書とも比べる（両方マージされると main で重なる）
    #[test]
    fn add_rejects_path_differing_only_in_case_from_own_unmerged_doc() {
        let repo = base_repo();
        let dp = open(&repo);
        let mut a = add("spec/new.md", "決済の仕様");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        assert_eq!(dp.add_doc(a).unwrap().status, "written");

        let e = dp.add_doc(add("spec/NEW.md", "別の仕様")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
        assert!(e.message.contains("spec/new.md"), "{}", e.message);
        // 要らなくなった自分のブランチの消し方も添える
        assert!(
            e.message
                .contains("git branch -D docs+/Test-User/spec-new-"),
            "{}",
            e.message
        );
        let e = dp.add_doc(add("Spec/other.md", "別の仕様")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
        assert!(e.message.contains("spec/"), "{}", e.message);
        assert_eq!(dp.status().unwrap().0.my_branches.pushed, 1);
    }

    /// 別のマシンで push した自分のブランチ（ローカルに無い）の文書とも比べる
    #[test]
    fn add_rejects_path_differing_only_in_case_from_own_remote_only_doc() {
        let repo = base_repo();
        let dp = open(&repo);
        let mut a = add("spec/new.md", "決済の仕様");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        let branch = dp.add_doc(a).unwrap().branch.unwrap();
        // このマシンにはローカルのブランチが無い（origin にだけある）
        git(&repo.clone, &["branch", "-q", "-D", &branch]);

        let e = dp.add_doc(add("spec/NEW.md", "別の仕様")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
        assert!(e.message.contains(&branch), "{}", e.message);
        // ローカルに無いブランチの消し方は示さず、origin のブランチを確かめて消すよう伝える
        assert!(!e.message.contains("git branch -D"), "{}", e.message);
        assert!(
            e.message.contains("GitHub でそのブランチも消して"),
            "{}",
            e.message
        );
    }

    /// origin でマージ済みで、まだ sync していない文書とも比べる（ローカルの公開ブランチにはまだ無い）
    #[test]
    fn add_rejects_path_differing_only_in_case_from_origin_public_not_synced() {
        let repo = base_repo();
        let dp = open(&repo);
        let mut a = add("spec/new.md", "決済の仕様");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        let branch = dp.add_doc(a).unwrap().branch.unwrap();
        // origin で PR がマージされた（ローカルの main は sync していないので進まない）
        git(
            &repo.clone,
            &[
                "push",
                "-q",
                "origin",
                &format!("refs/heads/{branch}:refs/heads/main"),
            ],
        );

        let e = dp.add_doc(add("spec/NEW.md", "別の仕様")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
        assert!(e.message.contains("origin の main"), "{}", e.message);
        // まだローカルに無いので、update の前に sync を案内する
        assert!(
            e.message
                .contains("sync で取り込んでから、そのパスで update を"),
            "{}",
            e.message
        );
    }

    /// 比べられない自分のブランチ（公開ブランチと共通の祖先が無い）があっても、関係のない add は止めない
    #[test]
    fn add_skips_own_branch_without_merge_base_in_case_check() {
        let repo = base_repo();
        let tree = git(&repo.clone, &["mktree"]);
        let orphan = git(&repo.clone, &["commit-tree", &tree, "-m", "orphan"]);
        git(
            &repo.clone,
            &["update-ref", "refs/heads/docs+/Test-User/orphan", &orphan],
        );
        let dp = open(&repo);
        let mut a = add("spec/new.md", "決済の仕様");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        let r = dp.add_doc(a).unwrap();
        assert_eq!(r.status, "written");
        // 飛ばしたことは warnings で伝える
        assert!(
            r.warnings
                .iter()
                .any(|w| w.contains("自分のブランチ docs+/Test-User/orphan と")),
            "{:?}",
            r.warnings
        );
    }

    /// origin の公開ブランチを、ローカルの main を動かさずに進める（別のメンバーのマージ）。
    fn advance_origin_main(repo: &TestRepo, path: &str, content: &str) {
        git(&repo.clone, &["fetch", "-q", "origin"]);
        git(
            &repo.clone,
            &["switch", "-q", "-c", "tmp-origin", "origin/main"],
        );
        let p = repo.clone.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
        git(&repo.clone, &["add", "-A"]);
        git(&repo.clone, &["commit", "-qm", "other"]);
        git(&repo.clone, &["push", "-q", "origin", "HEAD:main"]);
        git(&repo.clone, &["switch", "-q", "main"]);
        git(&repo.clone, &["branch", "-q", "-D", "tmp-origin"]);
    }

    /// オフラインで書いた add の再実行（push だけが残っている）は、その間に origin に
    /// 大文字小文字だけ違う文書が入っても止めない（コミット済みの文書を push できなくなるため）
    #[test]
    fn offline_add_rerun_is_not_blocked_by_case_collision() {
        let repo = base_repo();
        let dp = open(&repo);
        let origin = repo.origin.to_str().unwrap().to_string();
        git(
            &repo.clone,
            &["remote", "set-url", "origin", "/nonexistent/repo.git"],
        );
        let mut a = add("spec/offline.md", "回線なしで書く");
        a.tags = vec!["net".into()];
        a.summary = "オフライン".into();
        let r = dp.add_doc(a.clone()).unwrap();
        assert!(!r.state.unwrap().pushed);
        git(&repo.clone, &["remote", "set-url", "origin", &origin]);
        advance_origin_main(
            &repo,
            "documents/spec/Offline.md",
            &doc("別の文書", "net", "別", "本文"),
        );

        let r2 = dp.add_doc(a).unwrap();
        assert!(r2.state.unwrap().pushed, "{:?}", r2.warnings);
    }

    /// origin の公開ブランチで git の操作をしてから push する（ローカルの main は動かさない）。
    fn on_origin_main(repo: &TestRepo, ops: &[&[&str]]) {
        git(&repo.clone, &["fetch", "-q", "origin"]);
        git(
            &repo.clone,
            &["switch", "-q", "-c", "tmp-origin", "origin/main"],
        );
        for args in ops {
            git(&repo.clone, args);
        }
        git(&repo.clone, &["push", "-q", "origin", "HEAD:main"]);
        git(&repo.clone, &["switch", "-q", "main"]);
        git(&repo.clone, &["branch", "-q", "-D", "tmp-origin"]);
    }

    /// origin でフォルダの綴りが変わった（まだ sync していない）なら、新しい綴りに合わせた add は通し、
    /// 古い綴りの add は origin の綴りを示して断る（どちらの綴りでも断られて行き詰まらない）
    #[test]
    fn add_follows_folder_case_rename_on_origin_not_synced() {
        let repo = base_repo();
        let dp = open(&repo);
        on_origin_main(
            &repo,
            &[
                &["mv", "documents/ops", "documents/Ops-tmp"],
                &["mv", "documents/Ops-tmp", "documents/Ops"],
                &["commit", "-qm", "rename"],
            ],
        );
        let e = dp.add_doc(add("ops/new.md", "新しい手順")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
        assert!(e.message.contains("Ops/new.md"), "{}", e.message);
        assert!(e.message.contains("origin の main"), "{}", e.message);
        let mut a = add("Ops/new.md", "新しい手順");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        let r = dp.add_doc(a);
        assert!(r.is_ok(), "{r:?}");
    }

    /// 別のマシンで新しい origin の main から作った自分のブランチについて、その間に他のメンバーが
    /// 追加した文書を「自分のブランチで追加した」と数えない
    #[test]
    fn own_branch_from_newer_origin_main_counts_only_its_own_additions() {
        let repo = base_repo();
        let dp = open(&repo);
        // P2: 他のメンバーが spec/a.md を追加した
        advance_origin_main(&repo, "documents/spec/a.md", &doc("A", "api", "a", "本文"));
        // 別のマシンで、P2 から自分のブランチを作って push した
        git(&repo.clone, &["fetch", "-q", "origin"]);
        git(
            &repo.clone,
            &["switch", "-q", "-c", "tmp-own", "origin/main"],
        );
        std::fs::write(
            repo.clone.join("documents/spec/x.md"),
            doc("X", "api", "x", "本文"),
        )
        .unwrap();
        git(&repo.clone, &["add", "-A"]);
        git(&repo.clone, &["commit", "-qm", "own"]);
        git(
            &repo.clone,
            &[
                "push",
                "-q",
                "origin",
                "HEAD:refs/heads/docs+/Test-User/spec-x-000000",
            ],
        );
        git(&repo.clone, &["switch", "-q", "main"]);
        git(&repo.clone, &["branch", "-q", "-D", "tmp-own"]);
        // P3: spec/a.md が消された（ローカルの main は P1 のまま）
        on_origin_main(
            &repo,
            &[
                &["rm", "-q", "documents/spec/a.md"],
                &["commit", "-qm", "rm"],
            ],
        );

        let mut a = add("spec/A.md", "決済の仕様");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        let r = dp.add_doc(a);
        assert!(r.is_ok(), "{r:?}");
    }

    /// 書く先のブランチ（group）を別のマシンで新しい origin の main から作っていても、その間に他のメンバーが
    /// 追加して後で消された文書を、このブランチの文書と数えない
    #[test]
    fn current_branch_from_newer_origin_main_counts_only_its_own_changes() {
        let repo = base_repo();
        let dp = open(&repo);
        advance_origin_main(&repo, "documents/spec/a.md", &doc("A", "api", "a", "本文"));
        let group = branch_name("Test User", "", Some("g"));
        git(&repo.clone, &["fetch", "-q", "origin"]);
        git(
            &repo.clone,
            &["switch", "-q", "-c", "tmp-own", "origin/main"],
        );
        std::fs::write(
            repo.clone.join("documents/spec/x.md"),
            doc("X", "api", "x", "本文"),
        )
        .unwrap();
        git(&repo.clone, &["add", "-A"]);
        git(&repo.clone, &["commit", "-qm", "own"]);
        git(
            &repo.clone,
            &["push", "-q", "origin", &format!("HEAD:refs/heads/{group}")],
        );
        git(&repo.clone, &["switch", "-q", "main"]);
        git(&repo.clone, &["branch", "-q", "-D", "tmp-own"]);
        on_origin_main(
            &repo,
            &[
                &["rm", "-q", "documents/spec/a.md"],
                &["commit", "-qm", "rm"],
            ],
        );

        let mut a = add("spec/A.md", "決済の仕様");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        a.group = Some("g".into());
        let r = dp.add_doc(a);
        assert!(r.is_ok(), "{r:?}");
    }

    /// このブランチで変えた文書は、origin で消されていても（マージで残りうるので）比べる
    #[test]
    fn add_rejects_case_variant_of_doc_modified_on_branch_but_deleted_on_origin() {
        let repo = base_repo();
        let dp = open(&repo);
        let blob = dp
            .index()
            .unwrap()
            .get("ops/oncall.md")
            .unwrap()
            .blob
            .clone();
        let up = UpdateArgs {
            path: "ops/oncall.md".into(),
            base: blob,
            body: Some("新しい手順".into()),
            group: Some("g".into()),
            ..Default::default()
        };
        let mut r = dp.update_doc(up.clone()).unwrap();
        if r.status == "needs_review" {
            r = dp
                .update_doc(UpdateArgs {
                    check_token: r.check_token.clone(),
                    review: ok_all(&r),
                    ..up
                })
                .unwrap();
        }
        assert_eq!(r.status, "written", "{r:#?}");
        on_origin_main(
            &repo,
            &[
                &["rm", "-q", "documents/ops/oncall.md"],
                &["commit", "-qm", "rm"],
            ],
        );

        let mut a = add("ops/ONCALL.md", "別の文書");
        a.group = Some("g".into());
        let e = dp.add_doc(a).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
    }

    /// group の中で消してから綴りを変えて add する改名は、ローカルの main が origin より遅れていても通す
    #[test]
    fn group_case_rename_passes_while_local_main_is_behind() {
        let repo = base_repo();
        let dp = open(&repo);
        advance_origin_main(
            &repo,
            "documents/spec/other.md",
            &doc("別の文書", "net", "別", "本文"),
        );
        let blob = dp
            .index()
            .unwrap()
            .get("ops/oncall.md")
            .unwrap()
            .blob
            .clone();
        let del = DeleteArgs {
            path: "ops/oncall.md".into(),
            base: blob,
            group: Some("rename".into()),
            ..Default::default()
        };
        let mut r = dp.delete_doc(del.clone()).unwrap();
        if r.status == "needs_review" {
            r = dp
                .delete_doc(DeleteArgs {
                    check_token: r.check_token.clone(),
                    review: ok_all(&r),
                    ..del
                })
                .unwrap();
        }
        assert_eq!(r.status, "written", "{r:#?}");

        let mut a = add("ops/Oncall.md", "当番の手順");
        a.group = Some("rename".into());
        let r = dp.add_doc(a);
        assert!(r.is_ok(), "{r:?}");
    }

    /// 自分のほかのブランチがフォルダの綴りを変える改名をしていれば、新しい綴りの add は通し、古い綴りは断る
    /// （どちらの綴りでも断られて行き詰まらない）
    #[test]
    fn add_follows_folder_case_rename_on_own_branch() {
        let repo = base_repo();
        let dp = open(&repo);
        let group = branch_name("Test User", "", Some("rename"));
        git(&repo.clone, &["switch", "-q", "-c", "tmp-own"]);
        git(&repo.clone, &["mv", "documents/ops", "documents/Ops-tmp"]);
        git(&repo.clone, &["mv", "documents/Ops-tmp", "documents/Ops"]);
        git(&repo.clone, &["commit", "-qm", "rename"]);
        git(&repo.clone, &["branch", "-q", "-m", &group]);
        git(&repo.clone, &["switch", "-q", "main"]);

        let e = dp.add_doc(add("ops/new.md", "新しい手順")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
        assert!(e.message.contains(&group), "{}", e.message);
        let mut a = add("Ops/new.md", "新しい手順");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        let r = dp.add_doc(a).unwrap();
        // 改名の PR が取り下げられると重なるので、その前提で書いたことを伝える
        assert!(
            r.warnings.iter().any(|w| w.contains(&format!(
                "自分のブランチ {group} が ops の大文字小文字を変えている前提で書きます"
            ))),
            "{:?}",
            r.warnings
        );
    }

    /// 自分のブランチ（`group`）を、main から作って `files` を足し、`deleted` を消して残す。
    /// 大文字小文字を区別しないファイルシステムでは作業ツリーで綴りだけ違う改名を作れないので、
    /// 一時 index と大文字小文字を区別する設定で、ツリーだけを組み立てる。
    fn own_branch_with(repo: &TestRepo, group: &str, files: &[&str], deleted: &[&str]) -> String {
        let name = branch_name("Test User", "", Some(group));
        let index = repo
            .clone
            .parent()
            .unwrap()
            .join(format!("own-index-{group}"));
        let run = |args: &[&str]| -> String {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo.clone)
                .args(["-c", "core.ignorecase=false"])
                .args(args)
                .env("GIT_INDEX_FILE", &index)
                .output()
                .expect("git");
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        run(&["read-tree", "main"]);
        for d in deleted {
            run(&["update-index", "--force-remove", d]);
        }
        let blob_file = repo
            .clone
            .parent()
            .unwrap()
            .join(format!("own-blob-{group}"));
        std::fs::write(&blob_file, "# 文書\n").unwrap();
        let oid = run(&["hash-object", "-w", blob_file.to_str().unwrap()]);
        for f in files {
            run(&[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("100644,{oid},{f}"),
            ]);
        }
        let tree = run(&["write-tree"]);
        let commit = run(&["commit-tree", &tree, "-p", "main", "-m", "own"]);
        git(&repo.clone, &["branch", "-q", &name, &commit]);
        name
    }

    fn tagged_add(path: &str) -> AddArgs {
        let mut a = add(path, "新しい手順");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        a
    }

    /// 公開ブランチに ops/ があり、自分のブランチが改名ではなく OPS/ を足しているとき、
    /// 公開ブランチの綴りでは書けて、もう一方は公開ブランチの綴りを案内される（案内が行き来しない）
    #[test]
    fn own_branch_adding_other_spelling_does_not_deadlock_both_spellings() {
        let repo = base_repo();
        let dp = open(&repo);
        own_branch_with(&repo, "odd", &["documents/OPS/x.md"], &[]);

        assert_eq!(
            dp.add_doc(tagged_add("ops/new.md")).unwrap().status,
            "written"
        );
        let e = dp.add_doc(add("OPS/other.md", "別の手順")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
        assert!(e.message.contains("ops/other.md のように"), "{}", e.message);
    }

    /// 自分の別のブランチどうしで綴りが食い違っているときは、片方の綴りを案内せず、食い違いを伝える
    #[test]
    fn own_branches_disagreeing_on_spelling_are_reported() {
        let repo = base_repo();
        let dp = open(&repo);
        let x = own_branch_with(&repo, "x", &["documents/Spec2/a.md"], &[]);
        let y = own_branch_with(&repo, "y", &["documents/spec2/b.md"], &[]);

        for path in ["spec2/c.md", "Spec2/c.md"] {
            let e = dp.add_doc(add(path, "別の仕様")).unwrap_err();
            assert_eq!(e.code, Code::AlreadyExists, "{path}: {e:?}");
            assert!(e.message.contains("食い違っています"), "{}", e.message);
            assert!(
                e.message.contains(&x) && e.message.contains(&y),
                "{}",
                e.message
            );
            assert!(
                e.message.contains(&format!("git branch -D {x}"))
                    && e.message.contains(&format!("git branch -D {y}")),
                "{}",
                e.message
            );
        }
    }

    /// 自分の 1 本のブランチの中で綴りが食い違っているときも、どちらの綴りも案内せず、そのブランチを示す
    #[test]
    fn own_branch_with_both_spellings_is_reported() {
        let repo = base_repo();
        let dp = open(&repo);
        let x = own_branch_with(
            &repo,
            "x",
            &["documents/Spec2/a.md", "documents/spec2/b.md"],
            &[],
        );

        for path in ["spec2/c.md", "Spec2/c.md"] {
            let e = dp.add_doc(add(path, "別の仕様")).unwrap_err();
            assert_eq!(e.code, Code::AlreadyExists, "{path}: {e:?}");
            assert!(e.message.contains("食い違っています"), "{}", e.message);
            assert!(e.message.contains(&x), "{}", e.message);
            assert!(
                e.message.contains(&format!("git branch -D {x}")),
                "{}",
                e.message
            );
            assert!(
                e.message.contains("そのブランチを直すか消してから"),
                "{}",
                e.message
            );
            assert!(
                !e.message.contains(&format!("{path} のように")),
                "{}",
                e.message
            );
        }
    }

    /// 自分のブランチがフォルダの綴りを変え、ファイル名も変えて移しているとき、古い綴りの add は
    /// 黙って通さず、新しい綴りの add はそのブランチを前提にした warnings を付けて通す
    #[test]
    fn folder_move_with_file_rename_is_treated_as_case_rename() {
        let repo = base_repo();
        let dp = open(&repo);
        let x = own_branch_with(
            &repo,
            "x",
            &["documents/Ops/runbook.md"],
            &["documents/ops/oncall.md"],
        );

        let e = dp.add_doc(tagged_add("ops/new.md")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
        assert!(e.message.contains(&x), "{}", e.message);

        let r = dp.add_doc(tagged_add("Ops/new.md")).unwrap();
        assert!(
            r.warnings.iter().any(|w| w.contains(&x)),
            "{:?}",
            r.warnings
        );
    }

    #[test]
    fn spelling_move_needs_folder_or_whole_path_to_differ_only_in_spelling() {
        assert!(is_spelling_move("ops/a.md", "ops/A.md"));
        assert!(is_spelling_move("ops/a.md", "Ops/b.md"));
        assert!(is_spelling_move("ops/sub/a.md", "ops/Sub/b.md"));
        assert!(is_spelling_move("a/B/x.md", "A/b/y.md"));
        assert!(!is_spelling_move("ops/a.md", "ops/b.md"));
        assert!(!is_spelling_move("ops/a.md", "net/a.md"));
        assert!(!is_spelling_move("a.md", "b.md"));
    }

    /// 深いフォルダも既にある綴りに合わせた案を示し、その案のとおりに書ける
    #[test]
    fn folder_suggestion_fixes_every_level() {
        let repo = base_repo();
        repo.commit_files(
            &[("documents/a/B/x.md", &doc("x", "ops", "要約", "本文"))],
            "public",
        );
        let dp = open(&repo);

        let e = dp.add_doc(add("A/b/c.md", "新しい文書")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
        assert!(e.message.contains("a/B/c.md のように"), "{}", e.message);
        assert_eq!(
            dp.add_doc(tagged_add("a/B/c.md")).unwrap().status,
            "written"
        );
    }

    /// 自分の複数のブランチが同じフォルダの綴りを変える改名をしていれば、前提にした全部のブランチを、
    /// 並びが決まった順で warnings に出す
    #[test]
    fn warnings_name_every_own_branch_assumed_to_rename() {
        let repo = base_repo();
        repo.commit_files(
            &[
                ("documents/ops/a.md", &doc("a", "ops", "要約", "本文")),
                ("documents/ops/b.md", &doc("b", "ops", "要約", "本文")),
            ],
            "public",
        );
        let dp = open(&repo);
        let rename = |group: &str, moved: &str| {
            own_branch_with(
                &repo,
                group,
                &["documents/Ops/oncall.md", &format!("documents/Ops/{moved}")],
                &["documents/ops/oncall.md", &format!("documents/ops/{moved}")],
            )
        };
        let x = rename("x", "a.md");
        let y = rename("y", "b.md");

        let r = dp.add_doc(tagged_add("Ops/new.md")).unwrap();
        let note = r
            .warnings
            .iter()
            .find(|w| w.contains("大文字小文字を変えている前提"))
            .unwrap_or_else(|| panic!("{:?}", r.warnings));
        let (first, second) = if x < y { (&x, &y) } else { (&y, &x) };
        assert!(
            note.contains(&format!("自分のブランチ {first}、{second} が ops の")),
            "{note}"
        );
    }

    /// 文書フォルダの名前に `[` があっても、パターンとして読まれず、自分のブランチの追加と比べられる
    #[test]
    fn case_collision_check_treats_docs_dir_literally() {
        let repo = TestRepo::new();
        repo.commit_files(
            &[(
                "docs[1]/ops/oncall.md",
                &doc("当番の手順", "ops", "夜間の当番", "夜間は電話する"),
            )],
            "docs",
        );
        let dp = DocsPlus::open(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: Some("docs[1]".into()),
        })
        .unwrap();
        own_branch_with(&repo, "lit", &["docs[1]/Notes/n.md"], &[]);
        let e = dp.add_doc(add("notes/m.md", "別のメモ")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
        assert!(e.message.contains("Notes"), "{}", e.message);
    }

    /// 自分のほかのブランチが文書を消しただけ（改名ではない）なら、公開ブランチの綴りとは比べたままにする
    /// （そのブランチがマージされないこともある）
    #[test]
    fn own_branch_that_only_deletes_does_not_hide_public_spelling() {
        let repo = base_repo();
        let dp = open(&repo);
        let blob = dp
            .index()
            .unwrap()
            .get("ops/oncall.md")
            .unwrap()
            .blob
            .clone();
        let del = DeleteArgs {
            path: "ops/oncall.md".into(),
            base: blob,
            ..Default::default()
        };
        let mut r = dp.delete_doc(del.clone()).unwrap();
        if r.status == "needs_review" {
            r = dp
                .delete_doc(DeleteArgs {
                    check_token: r.check_token.clone(),
                    review: ok_all(&r),
                    ..del
                })
                .unwrap();
        }
        assert_eq!(r.status, "written", "{r:#?}");

        let e = dp.add_doc(add("OPS/ONCALL.md", "別の文書")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
        let e = dp.add_doc(add("OPS/new.md", "別の文書")).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
    }

    /// 同じ group（同じブランチ）の中の文書とも比べる
    #[test]
    fn add_rejects_path_differing_only_in_case_within_group() {
        let repo = base_repo();
        let dp = open(&repo);
        let mut a = add("spec/new.md", "決済の仕様");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        a.group = Some("g".into());
        assert_eq!(dp.add_doc(a).unwrap().status, "written");
        let mut b = add("SPEC/New.md", "別の仕様");
        b.group = Some("g".into());
        let e = dp.add_doc(b).unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
    }

    /// macOS（APFS）は Unicode の正規化の違いも同じ名前として扱うので、NFC と NFD だけ違うパスも断る
    #[test]
    fn add_rejects_path_differing_only_in_unicode_normalization() {
        let repo = TestRepo::new();
        repo.commit_files(
            &[(
                "documents/ops/caf\u{e9}.md",
                &doc("当番の手順", "ops", "夜間の当番", "夜間は電話する"),
            )],
            "docs",
        );
        let dp = open(&repo);
        let e = dp
            .add_doc(add("ops/CAFE\u{301}.md", "別の文書"))
            .unwrap_err();
        assert_eq!(e.code, Code::AlreadyExists, "{e:?}");
    }

    #[test]
    fn case_variant_namespaces_finds_only_case_differences() {
        let names = [
            "Moto/x",
            "moto/y",
            "MOTO/g-a-1",
            "moto/z",
            "motoko/a",
            "mOto",
            "other/moto",
        ];
        let find = |slug: &str| case_variant_namespaces(slug, names.iter().copied());
        assert_eq!(find("Moto"), ["MOTO", "mOto", "moto"]);
        assert_eq!(find("motoko"), Vec::<String>::new());
        assert_eq!(find("other"), Vec::<String>::new());
        assert_eq!(
            case_variant_namespaces("Moto", std::iter::empty()),
            Vec::<String>::new()
        );
    }

    /// ASCII 以外だけの名前の別の利用者（佐藤）が push した未マージのブランチに、田中は積まず、
    /// 書く前の確認の候補に出る
    #[test]
    fn non_ascii_users_do_not_share_branches() {
        let repo = base_repo();
        git(&repo.clone, &["config", "user.name", "佐藤"]);
        let sato = open(&repo).add_doc(new_spec()).unwrap();
        assert_eq!(sato.status, "written", "{sato:#?}");
        let sato_branch = sato.branch.unwrap();
        let sato_tip = origin_file(&repo, &sato_branch, "documents/spec/new.md").unwrap();

        git(&repo.clone, &["config", "user.name", "田中"]);
        let dp = open(&repo);
        let r = dp.add_doc(new_spec()).unwrap();
        assert_eq!(r.status, "needs_review", "{r:#?}");
        let c = r
            .candidates
            .iter()
            .find(|c| c.why == "unmerged_branch")
            .unwrap();
        assert_eq!(
            c.git_ref.as_deref(),
            Some(format!("origin/{sato_branch}").as_str())
        );
        // 佐藤のブランチは変わらない
        assert_eq!(
            origin_file(&repo, &sato_branch, "documents/spec/new.md").unwrap(),
            sato_tip
        );
        let mine = branch_name("田中", "spec/new.md", None);
        assert_ne!(mine, sato_branch);
        assert!(origin_file(&repo, &mine, "documents/spec/new.md").is_none());
    }

    /// ASCII 以外を含む利用者の名前空間はハッシュが付くので、origin に `docs+/taro/` があっても止めない
    #[test]
    fn namespace_case_check_uses_hashed_namespace() {
        let repo = base_repo();
        git(&repo.clone, &["config", "user.name", "山田 Taro"]);
        let main = git(&repo.clone, &["rev-parse", "main"]);
        git(
            &repo.clone,
            &[
                "push",
                "-q",
                "origin",
                &format!("{main}:refs/heads/docs+/taro/x"),
            ],
        );
        let dp = open(&repo);
        assert_eq!(dp.add_doc(new_spec()).unwrap().status, "written");
        // ハッシュまで同じで大文字小文字だけが違う名前空間なら止め、ハッシュ付きの名前空間を出す
        put_packed_ref(&repo.origin, "refs/heads/docs+/taro-b55d9d/x", &main);
        let e = dp.add_doc(new_spec()).unwrap_err();
        assert_eq!(e.code, Code::Git, "{e:?}");
        assert!(e.message.contains("docs+/Taro-b55d9d/"), "{}", e.message);
        assert!(e.message.contains("docs+/taro-b55d9d/"), "{}", e.message);
    }

    #[test]
    fn case_variant_namespaces_compares_after_reserved_underscore() {
        // 自分の名前空間の区切りは user_namespace_part（予約名には `_` を足した形）、origin の名前は実際の綴り。
        let part = user_namespace_part("Con");
        assert_eq!(part, "Con_");
        let names = ["con_/x", "con/y", "Con_/z"];
        assert_eq!(
            case_variant_namespaces(&part, names.iter().copied()),
            ["con_"]
        );
    }

    /// origin（テストでは bare リポジトリ）に、大文字小文字をそのまま保って ref を作る。
    /// 大文字小文字を区別しないファイルシステム（Windows・macOS）では、loose ref だと先にあるフォルダの
    /// 綴りになるので、packed-refs に書く（GitHub の origin の代わり）。
    fn put_packed_ref(origin: &Path, name: &str, oid: &str) {
        git(origin, &["pack-refs", "--all"]);
        let path = origin.join("packed-refs");
        let text = std::fs::read_to_string(&path).unwrap();
        let mut lines = text.lines();
        let header = lines.next().unwrap().to_string();
        let mut refs: Vec<String> = lines.map(str::to_string).collect();
        refs.push(format!("{oid} {name}"));
        refs.sort_by(|a, b| a.split(' ').nth(1).cmp(&b.split(' ').nth(1)));
        std::fs::write(&path, format!("{header}\n{}\n", refs.join("\n"))).unwrap();
        assert!(git(origin, &["for-each-ref", "--format=%(refname)"]).contains(name));
    }

    fn remember_by_docs_plus_fetch(dp: &DocsPlus) {
        let lock = dp.acquire_write_lock().unwrap();
        dp.fetch_origin(&lock).unwrap();
    }

    fn go_offline(repo: &TestRepo) {
        git(
            &repo.clone,
            &["remote", "set-url", "origin", "/nonexistent/repo.git"],
        );
    }

    fn new_spec() -> AddArgs {
        let mut a = add("spec/new.md", "決済の仕様");
        a.tags = vec!["api".into()];
        a.summary = "支払い".into();
        a
    }

    /// 自分のブランチを push して、自分の綴りのフォルダ（`docs+/Test-User/`）を先に作る。
    fn write_own_branch_first(dp: &DocsPlus) {
        let mut a = add("spec/one.md", "一つ目");
        a.tags = vec!["api".into()];
        a.summary = "一".into();
        assert_eq!(dp.add_doc(a).unwrap().status, "written");
    }

    /// 相手（利用者名 test-user）が `path` の文書を書いたブランチ（`docs+/test-user/...`）の名前。
    fn other_users_branch(path: &str) -> String {
        branch_name("Test User", path, None).replacen("docs+/Test-User/", "docs+/test-user/", 1)
    }

    #[test]
    fn fetch_head_branches_reads_exact_remote_names() {
        let fetch_head = "a\t\tbranch 'main' of https://example.com/r\n\
                          b\tnot-for-merge\tbranch 'docs+/Moto/a' of https://example.com/r\n\
                          c\tnot-for-merge\tbranch 'docs+/moto/b' of https://example.com/r\n\
                          d\tnot-for-merge\tbranch 'docs+/moto/c' of https://example.com/r\n\
                          e\tnot-for-merge\ttag 'docs+/x/v1' of https://example.com/r\n\
                          f\tnot-for-merge\tbranch 'feat/docs+/y' of https://example.com/r\n";
        let branches = fetch_head_branches(fetch_head);
        assert_eq!(branches, ["Moto/a", "moto/b", "moto/c"]);
        assert_eq!(namespaces_of(&branches), ["Moto", "moto"]);
        assert_eq!(fetch_head_branches(""), Vec::<String>::new());
    }

    /// 自分のフォルダが先にあって、相手の ref がその綴りで見えても、fetch で覚えた origin の名前で
    /// 気づく（後でオフラインで書くときも）
    #[test]
    fn write_refuses_offline_using_names_remembered_at_fetch() {
        let repo = base_repo();
        let dp = open(&repo);
        write_own_branch_first(&dp);
        // 相手（test-user）が同じ文書のブランチを push した
        let theirs = other_users_branch("spec/new.md");
        let main = git(&repo.clone, &["rev-parse", "main"]);
        put_packed_ref(&repo.origin, &format!("refs/heads/{theirs}"), &main);
        // lazy fetch などで fetch した後、オフラインになった
        remember_by_docs_plus_fetch(&dp);
        // 覚えた名前（Linux では ref の一覧にも出るので、何も覚えなくても通らないよう中身を確かめる）
        let saved =
            std::fs::read_to_string(dp.cfg.state_dir().unwrap().join(ORIGIN_NAMESPACES_FILE))
                .unwrap();
        assert_eq!(
            saved.lines().collect::<Vec<_>>(),
            ["Test-User", "test-user"]
        );
        go_offline(&repo);
        let e = dp.add_doc(new_spec()).unwrap_err();
        assert_eq!(e.code, Code::Git, "{e:?}");
        assert!(e.message.contains("docs+/test-user/"), "{}", e.message);
    }

    /// docs+ の fetch で覚えた後、docs+ の外の fetch（手や VS Code の `git fetch origin`）で入った名前も、
    /// 次の docs+ の fetch が失敗して FETCH_HEAD が空になったあとに見逃さない
    #[test]
    fn write_refuses_offline_using_names_from_fetch_outside_docs_plus() {
        let repo = base_repo();
        let dp = open(&repo);
        write_own_branch_first(&dp);
        remember_by_docs_plus_fetch(&dp);
        // 相手（test-user）が push し、docs+ を通さない fetch で入った
        // （一覧の名前は先にできた自分のフォルダの綴りになることがあるので、一覧との比べは大文字小文字を無視する）
        let main = git(&repo.clone, &["rev-parse", "main"]);
        put_packed_ref(
            &repo.origin,
            &format!("refs/heads/{}", other_users_branch("spec/x.md")),
            &main,
        );
        git(&repo.clone, &["fetch", "-q", "origin"]);
        go_offline(&repo);
        let e = dp.add_doc(new_spec()).unwrap_err();
        assert_eq!(e.code, Code::Git, "{e:?}");
        assert!(e.message.contains("docs+/test-user/"), "{}", e.message);
    }

    /// docs+ の外の fetch が別のリモートのもので、origin には無い名前なら止めない
    #[test]
    fn write_ignores_names_from_fetch_of_other_remote() {
        let repo = base_repo();
        let dp = open(&repo);
        remember_by_docs_plus_fetch(&dp);
        // origin とは別のリモート（upstream）にだけ、test-user の名前空間がある
        let upstream = tempfile::tempdir().unwrap();
        let up = upstream.path().join("up.git");
        git(
            upstream.path(),
            &[
                "clone",
                "-q",
                "--bare",
                repo.origin.to_str().unwrap(),
                "up.git",
            ],
        );
        let main = git(&repo.clone, &["rev-parse", "main"]);
        git(&up, &["update-ref", "refs/heads/docs+/test-user/x", &main]);
        git(
            &repo.clone,
            &["remote", "add", "upstream", up.to_str().unwrap()],
        );
        git(&repo.clone, &["fetch", "-q", "upstream"]);
        let fetch_head = std::fs::read_to_string(repo.clone.join(".git/FETCH_HEAD")).unwrap();
        assert!(fetch_head.contains("docs+/test-user/x"), "{fetch_head}");
        go_offline(&repo);
        assert_eq!(dp.add_doc(new_spec()).unwrap().status, "written");
    }

    /// 覚えた名前は、外の一部だけの fetch（`git fetch origin main`）のあとに docs+ の fetch が失敗しても消えない
    #[test]
    fn remembered_names_survive_partial_outside_fetch_and_failed_fetch() {
        let repo = base_repo();
        let dp = open(&repo);
        let main = git(&repo.clone, &["rev-parse", "main"]);
        git(
            &repo.clone,
            &[
                "push",
                "-q",
                "origin",
                &format!("{main}:refs/heads/docs+/other/x"),
            ],
        );
        remember_by_docs_plus_fetch(&dp);
        let file = dp.cfg.state_dir().unwrap().join(ORIGIN_NAMESPACES_FILE);
        let before = std::fs::read_to_string(&file).unwrap();
        assert!(before.lines().any(|l| l == "other"), "{before}");
        git(&repo.clone, &["fetch", "-q", "origin", "main"]);
        go_offline(&repo);
        remember_by_docs_plus_fetch(&dp);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    }

    /// fetch で覚えた origin の名前があれば、ローカルの ref の一覧（フォルダの綴りに引きずられる）より
    /// それを優先する。origin に無い綴りの ref がローカルに見えても止めない
    #[test]
    fn remembered_origin_names_take_precedence_over_ref_listing() {
        let repo = base_repo();
        let dp = open(&repo);
        // origin には自分の綴りしか無い状態で fetch して覚える
        remember_by_docs_plus_fetch(&dp);
        // ローカルの一覧には、別の綴りの名前が見えている（フォルダの綴りに引きずられた自分の ref など）
        let main = git(&repo.clone, &["rev-parse", "main"]);
        git(
            &repo.clone,
            &["update-ref", "refs/remotes/origin/docs+/test-user/x", &main],
        );
        go_offline(&repo);
        assert_eq!(dp.add_doc(new_spec()).unwrap().status, "written");
    }

    /// 利用者名の大文字小文字だけが違う名前空間（`docs+/test-user/`）が origin にあれば、書く前に断る。
    /// Windows・macOS では loose ref のフォルダが同じになり、相手のブランチを自分のブランチと取り違える
    #[test]
    fn write_refuses_when_origin_has_namespace_differing_only_in_case() {
        let repo = base_repo();
        // 別のメンバー（利用者名 test-user）が、同じ文書のブランチを push している
        let theirs = other_users_branch("spec/new.md");
        git(&repo.clone, &["switch", "-q", "-c", "tmp-other"]);
        std::fs::create_dir_all(repo.clone.join("documents/spec")).unwrap();
        std::fs::write(
            repo.clone.join("documents/spec/new.md"),
            doc("相手の仕様", "api", "相手が書いた", "相手の本文"),
        )
        .unwrap();
        git(&repo.clone, &["add", "-A"]);
        git(&repo.clone, &["commit", "-qm", "other"]);
        git(
            &repo.clone,
            &["push", "-q", "origin", &format!("HEAD:refs/heads/{theirs}")],
        );
        git(&repo.clone, &["switch", "-q", "main"]);
        git(&repo.clone, &["branch", "-q", "-D", "tmp-other"]);

        let dp = open(&repo);
        let e = dp.add_doc(new_spec()).unwrap_err();
        assert_eq!(e.code, Code::Git, "{e:?}");
        assert!(e.message.contains("docs+/test-user/"), "{}", e.message);
        // origin に自分の名前空間のブランチを作っていない
        let heads = git(&repo.origin, &["for-each-ref", "--format=%(refname)"]);
        assert!(!heads.contains("refs/heads/docs+/Test-User/"), "{heads}");
    }

    /// origin に届かないときも、前に fetch した ref に大文字小文字だけ違う名前空間があれば止める
    #[test]
    fn write_refuses_offline_when_fetched_refs_have_namespace_differing_only_in_case() {
        let repo = base_repo();
        let theirs = other_users_branch("spec/new.md");
        git(
            &repo.clone,
            &["push", "-q", "origin", &format!("main:refs/heads/{theirs}")],
        );
        git(&repo.clone, &["fetch", "-q", "origin"]);
        go_offline(&repo);
        let dp = open(&repo);
        let e = dp.add_doc(new_spec()).unwrap_err();
        assert_eq!(e.code, Code::Git, "{e:?}");
        assert!(e.message.contains("docs+/test-user/"), "{}", e.message);
    }

    #[test]
    fn review_gate_then_write_records_review_in_commit() {
        let repo = base_repo();
        let dp = open(&repo);
        let first = dp
            .add_doc(add("ops/oncall-night.md", "当番の夜間対応"))
            .unwrap();
        assert_eq!(first.status, "needs_review");
        assert_eq!(first.candidates[0].path, "ops/oncall.md");
        assert!(first.state.is_none());

        // review が足りないとエラー
        let mut a = add("ops/oncall-night.md", "当番の夜間対応");
        a.check_token = first.check_token.clone();
        assert!(dp.add_doc(a.clone()).is_err());

        a.review = ok_all(&first);
        let r = dp.add_doc(a.clone()).unwrap();
        assert_eq!(r.status, "written");
        let branch = r.branch.unwrap();
        let msg = git(
            &repo.clone,
            &["log", "-1", "--format=%B", &format!("refs/heads/{branch}")],
        );
        assert!(msg.contains("docs+: add ops/oncall-night.md"));
        assert!(
            msg.contains("docs-plus-review:\n  ok:        ops/oncall.md"),
            "{msg}"
        );

        // 内容を変えると token は使えない
        let mut changed = a;
        changed.path = "ops/other.md".into();
        assert_eq!(dp.add_doc(changed).unwrap().status, "needs_review");
    }

    #[test]
    fn update_checks_base_and_continues_on_own_branch() {
        let repo = base_repo();
        let dp = open(&repo);
        let blob = dp
            .index()
            .unwrap()
            .get("ops/oncall.md")
            .unwrap()
            .blob
            .clone();
        let wrong = UpdateArgs {
            path: "ops/oncall.md".into(),
            base: "0".repeat(40),
            body: Some("新しい本文".into()),
            ..Default::default()
        };
        assert_eq!(dp.update_doc(wrong).unwrap_err().code, Code::Conflict);

        let r = dp
            .update_doc(UpdateArgs {
                path: "ops/oncall.md".into(),
                base: blob.clone(),
                body: Some("新しい本文".into()),
                reason: Some("手順が変わった".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.status, "written", "{r:#?}");
        let branch = r.branch.clone().unwrap();
        let msg = git(
            &repo.clone,
            &["log", "-1", "--format=%B", &format!("refs/heads/{branch}")],
        );
        assert!(msg.contains(&format!("docs-plus-base: {blob}")));
        assert!(msg.contains("手順が変わった"));

        // 古い base（公開ブランチの blob）ではもう書けない。返ってきた blob なら続けて書ける
        let stale = UpdateArgs {
            path: "ops/oncall.md".into(),
            base: blob,
            body: Some("さらに".into()),
            ..Default::default()
        };
        let e = dp.update_doc(stale).unwrap_err();
        assert_eq!(e.code, Code::Conflict);
        assert!(e.message.contains("自分のブランチ"));
        let r2 = dp
            .update_doc(UpdateArgs {
                path: "ops/oncall.md".into(),
                base: r.blob.unwrap(),
                body: Some("さらに".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r2.branch.unwrap(), branch);
        let count = git(
            &repo.clone,
            &["rev-list", "--count", &format!("main..refs/heads/{branch}")],
        );
        assert_eq!(count, "2");

        // 変化がなければ書かない
        let same = dp
            .update_doc(UpdateArgs {
                path: "ops/oncall.md".into(),
                base: r2.blob.unwrap(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(same.status, "unchanged");
    }

    #[test]
    fn add_with_crlf_body_stores_lf_blob() {
        let repo = base_repo();
        let dp = open(&repo);
        let mut a = add("spec/crlf.md", "改行の確認");
        a.tags = vec!["eol".into()];
        a.summary = "CRLF の本文".into();
        a.body = "一行目\r\n二行目\r三行目\r\n".into();
        let r = dp.add_doc(a).unwrap();
        assert_eq!(r.status, "written", "{r:#?}");
        let blob = r.blob.unwrap();
        let branch = r.branch.unwrap();
        // 返した blob が、コミットした blob と同じ
        let committed = git(
            &repo.clone,
            &[
                "rev-parse",
                &format!("refs/heads/{branch}:documents/spec/crlf.md"),
            ],
        );
        assert_eq!(committed, blob);
        // hash-object --stdin は改行を変換しないので、docs+ が LF にそろえて渡している
        let bytes = dp
            .cfg
            .git
            .read_blobs(std::slice::from_ref(&blob))
            .unwrap()
            .remove(&blob)
            .unwrap();
        let content = String::from_utf8(bytes).unwrap();
        assert!(!content.contains('\r'), "{content:?}");
        assert!(
            content.ends_with("---\n\n一行目\n二行目\n三行目\n"),
            "{content:?}"
        );
        // push した先も同じ
        assert_eq!(
            origin_file(&repo, &branch, "documents/spec/crlf.md").as_deref(),
            Some(content.as_str())
        );
    }

    #[test]
    fn update_with_same_body_in_crlf_is_unchanged() {
        let repo = base_repo();
        let dp = open(&repo);
        let blob = dp
            .index()
            .unwrap()
            .get("ops/oncall.md")
            .unwrap()
            .blob
            .clone();
        // いったん docs+ で LF の本文を書く
        let r = dp
            .update_doc(UpdateArgs {
                path: "ops/oncall.md".into(),
                base: blob,
                body: Some("夜間は電話する\n朝に引き継ぐ\n".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.status, "written", "{r:#?}");
        let branch = r.branch.unwrap();
        let tip = git(&repo.clone, &["rev-parse", &format!("refs/heads/{branch}")]);
        let lf_blob = r.blob.unwrap();

        let update = |body: Option<&str>| {
            dp.update_doc(UpdateArgs {
                path: "ops/oncall.md".into(),
                base: lf_blob.clone(),
                body: body.map(str::to_string),
                ..Default::default()
            })
            .unwrap()
        };
        // 何も変えない update（変化なし）と、同じ本文を CRLF で渡した update は同じ結果になる
        let no_change = update(None);
        assert_eq!(no_change.status, "unchanged", "{no_change:#?}");
        assert_eq!(no_change.blob.as_deref(), Some(lf_blob.as_str()));
        let crlf = update(Some("夜間は電話する\r\n朝に引き継ぐ\r\n"));
        assert_eq!(
            serde_json::to_value(&crlf).unwrap(),
            serde_json::to_value(&no_change).unwrap()
        );
        // コミットも増えない
        assert_eq!(
            git(&repo.clone, &["rev-parse", &format!("refs/heads/{branch}")]),
            tip
        );
    }

    #[test]
    fn rejects_secrets_and_bad_fields() {
        let repo = base_repo();
        let dp = open(&repo);
        let mut a = add("x.md", "鍵");
        a.body = format!(
            "export TOKEN=ghp_{}",
            "aB3dE5fG7hJ9kL1mN3pQ5rS7tU9vW1xY3zA5"
        );
        assert_eq!(dp.add_doc(a).unwrap_err().code, Code::SecretDetected);
        let mut a = add("x.md", "理由に鍵");
        a.reason = Some("password: hunter2hunter2".into());
        assert_eq!(dp.add_doc(a).unwrap_err().code, Code::SecretDetected);
        let mut a = add("x.md", "長い");
        a.summary = "あ".repeat(81);
        assert_eq!(dp.add_doc(a).unwrap_err().code, Code::InvalidArgument);
        let mut a = add("x.md", "状態");
        a.status = Some("deleted".into());
        assert!(dp.add_doc(a).is_err());
        assert!(dp.add_doc(add("../x.md", "外")).is_err());
    }

    /// 文書のパスが Windows で使えない名前（予約名・使えない文字・`.` か空白で終わる区切り）なら、
    /// どの OS でも書く前に断る（#68。Windows では git の `Invalid path` になり、ほかの OS では書けて
    /// main を Windows で取り出せなくしていた）
    #[test]
    fn add_and_update_reject_paths_invalid_on_windows() {
        let repo = base_repo();
        let dp = open(&repo);
        for (path, why) in [
            ("aux.v2.md", "Windows の予約名"),
            ("con/a.md", "Windows の予約名"),
            ("ops/nul.md", "Windows の予約名"),
            ("Ops/COM1.md", "Windows の予約名"),
            ("ops/CONIN$.md", "Windows の予約名"),
            ("ops/a:b.md", "Windows で使えない文字"),
            ("ops/a?b.md", "Windows で使えない文字"),
            ("ops./a.md", "で終わる名前は Windows"),
            ("ops /a.md", "で終わる名前は Windows"),
            ("ops/com0.md", "Windows の予約名"),
            ("ops/com\u{b9}.md", "Windows の予約名"),
            ("LPT\u{b2}/a.md", "Windows の予約名"),
        ] {
            let e = dp.add_doc(add(path, "Windows で使えない名前")).unwrap_err();
            assert_eq!(e.code, Code::InvalidArgument, "{path}: {e}");
            assert!(e.message.contains(why), "{path}: {e}");
            // add では名前の直し方だけを案内する
            assert!(!e.message.contains("delete"), "{path}: {e}");
            let e = dp
                .update_doc(UpdateArgs {
                    path: path.into(),
                    base: "0".repeat(40),
                    body: Some("本文".into()),
                    ..Default::default()
                })
                .unwrap_err();
            assert_eq!(e.code, Code::InvalidArgument, "{path}: {e}");
            assert!(e.message.contains(why), "{path}: {e}");
            // update では、ほかの OS で書かれた既にある文書を直すには、delete して別のパスで
            // add し直すしかないことを案内する
            assert!(
                e.message.contains("delete してから")
                    && e.message.contains("別のパスで add し直してください"),
                "{path}: {e}"
            );
        }
        // パスのほかの不正は、update でも今までどおりの案内（delete は勧めない）
        let e = dp
            .update_doc(UpdateArgs {
                path: "../x.md".into(),
                base: "0".repeat(40),
                body: Some("本文".into()),
                ..Default::default()
            })
            .unwrap_err();
        assert_eq!(e.code, Code::InvalidArgument, "{e}");
        assert!(!e.message.contains("delete"), "{e}");
        // 絶対パス（`/` 始まり・ドライブ付き）は、使えない文字を含んでいても「相対パスに」で断り、
        // delete は勧めない（`/` 始まりと `C:\...` は delete もできない。`C:/...` は delete できるが、
        // `C:` というフォルダの文書はまずできないので、パスの形ごとに案内を変えない）
        for path in ["/tmp/a:b.md", "/tmp/a?b.md", "C:\\x\\a.md", "C:/x/a.md"] {
            let e = dp
                .update_doc(UpdateArgs {
                    path: path.into(),
                    base: "0".repeat(40),
                    body: Some("本文".into()),
                    ..Default::default()
                })
                .unwrap_err();
            assert_eq!(e.code, Code::InvalidArgument, "{path}: {e}");
            assert!(
                e.message.contains("文書フォルダからの相対パス"),
                "{path}: {e}"
            );
            assert!(!e.message.contains("delete"), "{path}: {e}");
            // add_doc は先頭の `/` を取ってから検証する（今までの挙動）ので、`/` 始まりは
            // paths.rs のテストで確かめる
            if !path.starts_with('/') {
                let e = dp.add_doc(add(path, "本文")).unwrap_err();
                assert!(
                    e.message.contains("文書フォルダからの相対パス"),
                    "{path}: {e}"
                );
            }
        }
        // ブランチも作らない
        for dir in [&repo.clone, &repo.origin] {
            assert_eq!(
                git(
                    dir,
                    &["for-each-ref", "--format=%(refname)", "refs/heads/docs+"]
                ),
                ""
            );
        }
        // 当たらない近い名前は書ける
        dp.add_doc(add("ops/console.md", "似た名前")).unwrap();
    }

    /// git が index に入れないパスは、git の生の `Invalid path` にせず、書く前に理由を返して断る
    #[test]
    fn add_and_update_reject_paths_git_cannot_index() {
        let repo = base_repo();
        let dp = open(&repo);
        for (path, why) in [
            ("ops/git~1/a.md", "`.git` の別名"),
            ("GIT~1/a.md", "`.git` の別名"),
            ("\u{200c}.git/a.md", "`.git` の別名"),
            ("\u{200c}git~1/a.md", "`.git` の別名"),
            ("ops/git\u{200c}~1/a.md", "`.git` の別名"),
            ("GIT~1\u{feff}/a.md", "`.git` の別名"),
            ("ops//a.md", "空のフォルダ名"),
        ] {
            let e = dp.add_doc(add(path, "git が扱えない名前")).unwrap_err();
            assert_eq!(e.code, Code::InvalidArgument, "{path:?}: {e}");
            assert!(e.message.contains(why), "{path:?}: {e}");
            let e = dp
                .update_doc(UpdateArgs {
                    path: path.into(),
                    base: "0".repeat(40),
                    body: Some("本文".into()),
                    ..Default::default()
                })
                .unwrap_err();
            assert_eq!(e.code, Code::InvalidArgument, "{path:?}: {e}");
            assert!(e.message.contains(why), "{path:?}: {e}");
        }
        for dir in [&repo.clone, &repo.origin] {
            assert_eq!(
                git(
                    dir,
                    &["for-each-ref", "--format=%(refname)", "refs/heads/docs+"]
                ),
                ""
            );
        }
        // 当たらない近い名前は書ける
        dp.add_doc(add("ops/git~2/a.md", "似た名前")).unwrap();
    }

    /// 予約名の文書がすでにあっても、消せなくはしない（delete はこの検証を通さない）
    #[test]
    fn delete_does_not_reject_windows_reserved_paths() {
        let repo = base_repo();
        let dp = open(&repo);
        let e = dp
            .delete_doc(DeleteArgs {
                path: "con/a.md".into(),
                base: "0".repeat(40),
                ..Default::default()
            })
            .unwrap_err();
        assert_eq!(e.code, Code::NotFound, "{e}");
    }

    #[test]
    fn conflict_decisions_flow() {
        let repo = base_repo();
        let dp = open(&repo);
        let first = dp
            .add_doc(add("ops/oncall-v2.md", "当番の手順の改定"))
            .unwrap();
        assert_eq!(first.status, "needs_review");

        let store = dp.conflicts();
        let c = store
            .open("ops/oncall-v2.md", "ops/oncall.md", "新: 朝 ／ 旧: 夜")
            .unwrap();
        let mut a = add("ops/oncall-v2.md", "当番の手順の改定");
        a.check_token = first.check_token.clone();
        a.review = vec![Verdict {
            path: "ops/oncall.md".into(),
            verdict: VerdictKind::Conflict,
            conflict_id: Some(c.id),
        }];
        // まだ判断が無い
        assert_eq!(dp.add_doc(a.clone()).unwrap_err().code, Code::NeedsDecision);
        assert_eq!(dp.status().unwrap().0.open_conflicts.len(), 1);

        // drop_new は記録を残さないので、その id では書けない
        let idx = dp.index().unwrap();
        store.resolve(&idx, c.id, Decision::DropNew, None).unwrap();
        assert_eq!(dp.add_doc(a.clone()).unwrap_err().code, Code::NotFound);
        assert!(dp.status().unwrap().0.open_conflicts.is_empty());

        let c = store
            .open("ops/oncall-v2.md", "ops/oncall.md", "新: 朝 ／ 旧: 夜")
            .unwrap();
        store
            .resolve(&idx, c.id, Decision::KeepBoth, Some("前提が違う"))
            .unwrap();
        a.review[0].conflict_id = Some(c.id);
        let r = dp.add_doc(a).unwrap();
        assert_eq!(r.status, "written", "{r:#?}");
        let branch = r.branch.unwrap();
        let decision = conflict::pair_file("ops/oncall-v2.md", "ops/oncall.md");
        let yaml = origin_file(&repo, &branch, &decision).unwrap();
        assert!(yaml.contains("keep_both"));
        let msg = git(
            &repo.clone,
            &["log", "-1", "--format=%B", &format!("refs/heads/{branch}")],
        );
        assert!(
            msg.contains("keep_both: ops/oncall-v2.md <-> ops/oncall.md"),
            "{msg}"
        );
        // 判断ファイルに移したので、ローカルの記録は消える
        assert!(store.get(c.id).unwrap().is_none());

        // マージ前でも、自分のブランチの判断ファイルを見て、同じ組をまた聞かない
        let r = dp
            .update_doc(UpdateArgs {
                path: "ops/oncall-v2.md".into(),
                base: r.blob.unwrap(),
                body: Some("朝に交代する（追記）".into()),
                ..Default::default()
            })
            .unwrap();
        assert!(
            r.candidates.iter().all(|c| c.path != "ops/oncall.md"),
            "{r:#?}"
        );
    }

    #[test]
    fn defer_is_written_with_a_note_for_the_leader() {
        let repo = base_repo();
        let dp = open(&repo);
        let first = dp
            .add_doc(add("ops/oncall-v3.md", "当番の手順の別案"))
            .unwrap();
        let c = dp
            .conflicts()
            .open("ops/oncall-v3.md", "ops/oncall.md", "違う")
            .unwrap();
        let idx = dp.index().unwrap();
        dp.conflicts()
            .resolve(&idx, c.id, Decision::Defer, None)
            .unwrap();
        // 保留は、書き込むまでは未解決として数える
        assert_eq!(dp.status().unwrap().0.open_conflicts.len(), 1);
        let mut a = add("ops/oncall-v3.md", "当番の手順の別案");
        a.check_token = first.check_token;
        a.review = vec![Verdict {
            path: "ops/oncall.md".into(),
            verdict: VerdictKind::Conflict,
            conflict_id: Some(c.id),
        }];
        let r = dp.add_doc(a).unwrap();
        let msg = git(
            &repo.clone,
            &[
                "log",
                "-1",
                "--format=%B",
                &format!("refs/heads/{}", r.branch.unwrap()),
            ],
        );
        assert!(
            msg.contains("defer:     ops/oncall-v3.md <-> ops/oncall.md   # 未判断"),
            "{msg}"
        );
        // コミットメッセージに「未判断」と残ったので、ローカルの記録は消える（リーダーが PR で決める）
        assert!(dp.status().unwrap().0.open_conflicts.is_empty());
    }

    #[test]
    fn group_shares_branch_and_token() {
        let repo = base_repo();
        repo.commit_files(
            &[(
                "documents/spec/pay.md",
                &doc("支払い", "api", "支払いの流れ", "当番に連絡"),
            )],
            "pay",
        );
        let dp = open(&repo);
        let first = dp
            .add_doc(AddArgs {
                group: Some("当番の整理".into()),
                ..add("ops/oncall-new.md", "当番の手順の新版")
            })
            .unwrap();
        assert_eq!(first.status, "needs_review");
        let mut a = add("ops/oncall-new.md", "当番の手順の新版");
        a.group = Some("当番の整理".into());
        a.check_token = first.check_token.clone();
        a.review = ok_all(&first);
        let r = dp.add_doc(a).unwrap();
        assert_eq!(r.status, "written");
        // 同じ group の後続に使う check_token が返る
        assert!(r.check_token.is_some());

        // 同じ group の後続は、その token で確認を飛ばせる（group 全体を確認済み）
        let idx = dp.index().unwrap();
        let r2 = dp
            .update_doc(UpdateArgs {
                path: "ops/oncall.md".into(),
                base: idx.get("ops/oncall.md").unwrap().blob.clone(),
                body: Some("新版に合わせた".into()),
                group: Some("当番の整理".into()),
                check_token: r.check_token.clone(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r2.status, "written", "{r2:#?}");
        assert_eq!(r2.branch, r.branch);
    }

    #[test]
    fn other_members_unmerged_branch_is_a_candidate() {
        let repo = base_repo();
        // 別のメンバーが同じ文書を変えたブランチを push している
        git(&repo.clone, &["switch", "-q", "-c", "feat/other"]);
        std::fs::write(
            repo.clone.join("documents/ops/oncall.md"),
            doc("当番の手順", "ops", "夜間の当番", "朝に電話する"),
        )
        .unwrap();
        git(&repo.clone, &["commit", "-qam", "other"]);
        git(&repo.clone, &["push", "-q", "origin", "feat/other"]);
        git(&repo.clone, &["switch", "-q", "main"]);
        git(&repo.clone, &["branch", "-q", "-D", "feat/other"]);

        let dp = open(&repo);
        let blob = dp
            .index()
            .unwrap()
            .get("ops/oncall.md")
            .unwrap()
            .blob
            .clone();
        let r = dp
            .update_doc(UpdateArgs {
                path: "ops/oncall.md".into(),
                base: blob,
                body: Some("昼に電話する".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.status, "needs_review", "{r:#?}");
        let c = r
            .candidates
            .iter()
            .find(|c| c.why == "unmerged_branch")
            .unwrap();
        assert_eq!(c.path, "ops/oncall.md");
        assert_eq!(c.git_ref.as_deref(), Some("origin/feat/other"));
    }

    #[test]
    fn stage_compares_origin_and_local_public_explicitly() {
        let repo = base_repo();
        let dp = open(&repo);
        let mut a = add("spec/stage.md", "段階の確認");
        a.tags = vec!["stage".into()];
        let r = dp.add_doc(a).unwrap();
        assert_eq!(r.status, "written", "{r:#?}");
        let branch = r.branch.unwrap();
        assert_eq!(dp.my_branches().unwrap().pushed, 1);

        // origin でマージされた（ローカルの公開ブランチはまだ）
        git(
            &repo.clone,
            &[
                "push",
                "-q",
                "origin",
                &format!("refs/heads/{branch}:refs/heads/main"),
            ],
        );
        git(&repo.clone, &["fetch", "-q", "origin"]);
        let b = dp.my_branches().unwrap();
        assert_eq!((b.merged_on_origin, b.synced), (1, 0), "{b:#?}");
        // 読みはローカルの公開ブランチなので、まだ見えない
        assert!(dp.index().unwrap().get("spec/stage.md").is_none());

        // sync でローカルの公開ブランチを進めると synced
        dp.sync(false).unwrap();
        let b = dp.my_branches().unwrap();
        assert_eq!((b.merged_on_origin, b.synced), (0, 1), "{b:#?}");
        assert!(dp.index().unwrap().get("spec/stage.md").is_some());
    }

    #[test]
    fn check_token_is_invalid_after_public_branch_moves() {
        let repo = base_repo();
        let dp = open(&repo);
        let first = dp
            .add_doc(add("ops/oncall-v4.md", "当番の手順の案"))
            .unwrap();
        assert_eq!(first.status, "needs_review");
        // 公開ブランチが進んだ
        repo.commit_files(
            &[("documents/misc.md", &doc("雑記", "misc", "雑記", "x"))],
            "misc",
        );
        let mut a = add("ops/oncall-v4.md", "当番の手順の案");
        a.check_token = first.check_token.clone();
        a.review = ok_all(&first);
        let r = dp.add_doc(a).unwrap();
        assert_eq!(r.status, "needs_review");
        assert_ne!(r.check_token, first.check_token);
        assert!(r.next_step.unwrap().contains("無効"));
    }

    #[test]
    fn offline_add_commits_locally_and_rerun_only_pushes() {
        let repo = base_repo();
        let dp = open(&repo);
        let origin = repo.origin.to_str().unwrap().to_string();
        git(
            &repo.clone,
            &["remote", "set-url", "origin", "/nonexistent/repo.git"],
        );

        let mut a = add("spec/offline.md", "回線なしで書く");
        a.tags = vec!["net".into()];
        a.summary = "オフライン".into();
        let r = dp.add_doc(a.clone()).unwrap();
        assert_eq!(r.status, "written");
        let state = r.state.unwrap();
        assert!(state.committed && !state.pushed);
        assert_eq!(state.stage, "local_only");
        assert_eq!(dp.status().unwrap().1.fetch_status, "failed");

        // update / delete も止めない。base はローカルの公開ブランチと比べる（OPEN_DECISIONS #13・#20）
        let blob = dp
            .index()
            .unwrap()
            .get("ops/oncall.md")
            .unwrap()
            .blob
            .clone();
        let u = dp
            .update_doc(UpdateArgs {
                path: "ops/oncall.md".into(),
                base: blob,
                body: Some("x".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(u.status, "written", "{u:#?}");
        assert!(u.warnings.iter().any(|w| w.contains("fetch に失敗")));
        assert_eq!(u.state.unwrap().stage, "local_only");

        // 回線が戻ったら、同じ引数で push だけが進む（コミットは増えない）
        git(&repo.clone, &["remote", "set-url", "origin", &origin]);
        let branch = r.branch.unwrap();
        let before = git(&repo.clone, &["rev-parse", &format!("refs/heads/{branch}")]);
        let r2 = dp.add_doc(a).unwrap();
        assert!(r2.state.unwrap().pushed);
        assert_eq!(
            git(&repo.clone, &["rev-parse", &format!("refs/heads/{branch}")]),
            before
        );
        assert!(r2.warnings.iter().any(|w| w.contains("増やしていません")));
    }

    #[test]
    fn delete_warns_backlinks_and_merged_branch_restarts() {
        let repo = base_repo();
        repo.commit_files(
            &[(
                "documents/spec/pay.md",
                "---\ntitle: 支払い\ntags: [api]\nsummary: 流れ\nrelated: [ops/oncall.md]\n---\n本文\n",
            )],
            "pay",
        );
        let dp = open(&repo);
        let blob = dp
            .index()
            .unwrap()
            .get("ops/oncall.md")
            .unwrap()
            .blob
            .clone();
        let first = dp
            .delete_doc(DeleteArgs {
                path: "ops/oncall.md".into(),
                base: blob.clone(),
                reason: Some("統合した".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(first.status, "needs_review");
        assert_eq!(first.candidates[0].why, "backlink");
        let r = dp
            .delete_doc(DeleteArgs {
                path: "ops/oncall.md".into(),
                base: blob,
                check_token: first.check_token.clone(),
                review: ok_all(&first),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.status, "written");
        assert!(r.warnings.iter().any(|w| w.contains("リンク切れ")));
        let branch = r.branch.unwrap();
        assert!(origin_file(&repo, &branch, "documents/ops/oncall.md").is_none());

        // リーダーが squash マージした（内容が同じコミットを main に積み、ブランチは消した）
        git(&repo.clone, &["rm", "-q", "documents/ops/oncall.md"]);
        git(&repo.clone, &["commit", "-qm", "squash"]);
        git(&repo.clone, &["push", "-q", "origin", "main"]);
        git(&repo.clone, &["push", "-q", "origin", "--delete", &branch]);
        let (status, _) = dp.status().unwrap();
        assert_eq!(
            status.my_branches.synced + status.my_branches.merged_on_origin,
            1
        );

        // 同じパスに書くと、マージ済みのブランチは公開ブランチから作り直す
        let mut a = add("ops/oncall.md", "当番の手順 第2版");
        a.tags = vec!["ops".into()];
        let r = dp.add_doc(a).unwrap();
        let r = if r.status == "needs_review" {
            let mut a = add("ops/oncall.md", "当番の手順 第2版");
            a.check_token = r.check_token.clone();
            a.review = ok_all(&r);
            dp.add_doc(a).unwrap()
        } else {
            r
        };
        assert_eq!(r.status, "written", "{r:#?}");
        assert!(r.state.unwrap().pushed);
        let count = git(
            &repo.clone,
            &[
                "rev-list",
                "--count",
                &format!("origin/main..refs/heads/{branch}"),
            ],
        );
        assert_eq!(count, "1");
    }

    /// ほかの OS から、Windows で作業ツリーに置けない名前の文書を main に入れたのと同じ状態にする。
    /// 木は index を使わずに `Git::edit_tree` で作る（Windows でも、ほかの OS で書いたのと同じ木になる）。
    fn push_windows_unsafe_docs(repo: &TestRepo, files: &[(&str, &str)]) {
        let g = crate::git::Git::discover(&repo.clone).unwrap();
        let blobs: Vec<(&str, String)> = files
            .iter()
            .map(|(path, content)| (*path, g.hash_object(content.as_bytes(), true).unwrap()))
            .collect();
        let changes: Vec<(&str, Option<&str>)> = blobs
            .iter()
            .map(|(path, blob)| (*path, Some(blob.as_str())))
            .collect();
        let base = git(&repo.clone, &["rev-parse", "main^{tree}"]);
        push_main_tree(repo, &g.edit_tree(&base, &changes).unwrap());
    }

    /// main の木のルートに、`.git` とみなされる名前（`git~1` など）のフォルダ `alias` を足し、その下に
    /// `name` の文書を置いて main に入れる。`edit_tree` はこうした名前に書くことを断るので、ルートだけは
    /// `ls-tree -z` で読んで `mktree -z` で作る。
    fn push_dotgit_alias_doc(repo: &TestRepo, alias: &str, name: &str, content: &str) {
        let g = crate::git::Git::discover(&repo.clone).unwrap();
        let blob = g.hash_object(content.as_bytes(), true).unwrap();
        let empty = g.mktree_blobs(&[]).unwrap();
        let sub = g.edit_tree(&empty, &[(name, Some(&blob))]).unwrap();
        let mut input = g.run(&["ls-tree", "-z", "main^{tree}"]).unwrap();
        input.extend_from_slice(format!("040000 tree {sub}\t{alias}\0").as_bytes());
        let root = g.text_with_input(&["mktree", "-z"], &input).unwrap();
        push_main_tree(repo, &root);
    }

    /// `tree` を main の次のコミットにして、ローカルと origin の main を進める。
    /// clone の作業ツリーは別のブランチに移しておく（作業ツリーには置けない名前があるため）。
    fn push_main_tree(repo: &TestRepo, tree: &str) {
        git(&repo.clone, &["switch", "-q", "-c", "work"]);
        let commit = git(
            &repo.clone,
            &["commit-tree", tree, "-p", "main", "-m", "from another OS"],
        );
        git(&repo.clone, &["update-ref", "refs/heads/main", &commit]);
        git(&repo.clone, &["push", "-q", "origin", "main"]);
        git(&repo.clone, &["fetch", "-q", "origin"]);
    }

    /// 一時 index をやめても、git が `.git` とみなす名前（`git~1`・末尾の `.` や空白・HFS の見えない文字を
    /// 挟んだもの）のパスへの add は、書く前に invalid_argument で断る。ブランチも ref も作らない。
    /// 文書フォルダがルートでも、`documents` の下でも同じ。
    #[test]
    fn add_refuses_dotgit_alias_paths() {
        let repo = base_repo();
        for (docs_dir, path) in [
            ("", "git~1/a.md"),
            ("", "GIT~1 /a.md"),
            ("", "\u{200c}.git/a.md"),
            ("documents", "ops/git~1/a.md"),
            ("documents", "ops/\u{feff}.g\u{200d}it/a.md"),
        ] {
            let dp = DocsPlus::open(&Overrides {
                repo: Some(repo.clone.clone()),
                docs_dir: Some(docs_dir.to_string()),
            })
            .unwrap();
            let refs_before = git(&repo.clone, &["for-each-ref"]);
            let remote_before = git(&repo.origin, &["for-each-ref"]);
            let e = match dp.add_doc(add(path, "別名の手順")) {
                Ok(first) if first.status == "needs_review" => {
                    let mut a = add(path, "別名の手順");
                    a.check_token = first.check_token.clone();
                    a.review = ok_all(&first);
                    dp.add_doc(a).unwrap_err()
                }
                other => other.unwrap_err(),
            };
            assert_eq!(e.code, Code::InvalidArgument, "{path}: {e:?}");
            assert!(
                e.message.contains("git が `.git` とみなす名前"),
                "{path}: {e:?}"
            );
            assert_eq!(git(&repo.clone, &["for-each-ref"]), refs_before, "{path}");
            assert_eq!(
                git(&repo.origin, &["for-each-ref"]),
                remote_before,
                "{path}"
            );
        }
        // 近い名前は今までどおり書ける
        let dp = open(&repo);
        let first = dp.add_doc(add("ops/git~2/a.md", "近い名前の手順")).unwrap();
        let r = written(first, |t, v| {
            let mut a = add("ops/git~2/a.md", "近い名前の手順");
            a.check_token = t;
            a.review = v;
            dp.add_doc(a).unwrap()
        });
        assert!(origin_file(&repo, &r.branch.unwrap(), "documents/ops/git~2/a.md").is_some());
    }

    /// 確認を求められたら、候補を全部 ok にしてもう一度書く。
    fn written(
        first: WriteResult,
        retry: impl FnOnce(Option<String>, Vec<Verdict>) -> WriteResult,
    ) -> WriteResult {
        let r = if first.status == "needs_review" {
            retry(first.check_token.clone(), ok_all(&first))
        } else {
            first
        };
        assert_eq!(r.status, "written", "{r:#?}");
        assert!(r.state.as_ref().unwrap().pushed, "{r:#?}");
        r
    }

    /// Windows で使えない名前（予約名・`:` を含む名前）の文書がほかの OS から main に入っていても、
    /// Windows でもその文書を読めて delete でき、関係の無い文書の add もできる。
    /// 書き込みが一時 index を使っていると、git for Windows の `read-tree` がこうしたパスを拒んでいた。
    #[test]
    fn writes_succeed_when_public_branch_has_windows_unsafe_paths() {
        let repo = base_repo();
        let unsafe_docs = ["con.md", "ops/nul.md", "ops/a:b.md"];
        let contents: Vec<(String, String)> = unsafe_docs
            .iter()
            .map(|p| {
                (
                    format!("documents/{p}"),
                    doc(&format!("{p} の手順"), "ops", "ほかの OS で書いた", "本文"),
                )
            })
            .collect();
        let files: Vec<(&str, &str)> = contents
            .iter()
            .map(|(p, c)| (p.as_str(), c.as_str()))
            .collect();
        push_windows_unsafe_docs(&repo, &files);
        let dp = open(&repo);

        // 読む操作は git のオブジェクトから読むので、もともと動く
        let index = dp.index().unwrap();
        for p in unsafe_docs {
            assert!(index.get(p).is_some(), "{p}");
        }
        let (got, _) = dp
            .get(&crate::docs::GetParams {
                paths: unsafe_docs.iter().map(|p| p.to_string()).collect(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(got.docs.len(), 3, "{got:#?}");

        // その文書の delete
        for (i, p) in ["con.md", "ops/a:b.md"].into_iter().enumerate() {
            let blob = index.get(p).unwrap().blob.clone();
            let args = |check_token, review| DeleteArgs {
                path: p.into(),
                base: blob.clone(),
                reason: Some("Windows で取り出せない名前なので消す".into()),
                check_token,
                review,
                ..Default::default()
            };
            let first = dp.delete_doc(args(None, Vec::new())).unwrap();
            let r = written(first, |t, v| dp.delete_doc(args(t, v)).unwrap());
            let branch = r.branch.unwrap();
            assert!(origin_file(&repo, &branch, &format!("documents/{p}")).is_none());
            // ほかの文書は残る
            for other in unsafe_docs.iter().filter(|o| **o != p) {
                assert!(
                    origin_file(&repo, &branch, &format!("documents/{other}")).is_some(),
                    "{i}: {other}"
                );
            }
            assert!(origin_file(&repo, &branch, "documents/ops/oncall.md").is_some());
        }

        // 関係の無い文書の add
        let first = dp.add_doc(add("ops/new.md", "新しい手順")).unwrap();
        let r = written(first, |t, v| {
            let mut a = add("ops/new.md", "新しい手順");
            a.check_token = t;
            a.review = v;
            dp.add_doc(a).unwrap()
        });
        let branch = r.branch.unwrap();
        assert!(origin_file(&repo, &branch, "documents/ops/new.md").is_some());
        for p in unsafe_docs {
            assert!(
                origin_file(&repo, &branch, &format!("documents/{p}")).is_some(),
                "{p}"
            );
        }
    }

    /// `.` で始まるフォルダ（`.github/docs`）が文書フォルダでも、設定を読めて、その中の文書を読め、delete できる
    #[test]
    fn dot_prefixed_docs_dir_can_read_and_delete() {
        let repo = TestRepo::new();
        repo.commit_files(
            &[(
                ".github/docs/ops/oncall.md",
                &doc("当番の手順", "ops", "夜間の当番", "夜間は電話する"),
            )],
            "docs",
        );
        let dp = DocsPlus::open(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: Some(".github/docs".into()),
        })
        .unwrap();
        let blob = dp
            .index()
            .unwrap()
            .get("ops/oncall.md")
            .unwrap()
            .blob
            .clone();
        let (got, _) = dp
            .get(&crate::docs::GetParams {
                paths: vec!["ops/oncall.md".into()],
                ..Default::default()
            })
            .unwrap();
        assert_eq!(got.docs.len(), 1, "{got:#?}");

        let args = |check_token, review| DeleteArgs {
            path: "ops/oncall.md".into(),
            base: blob.clone(),
            reason: Some("消す".into()),
            check_token,
            review,
            ..Default::default()
        };
        let first = dp.delete_doc(args(None, Vec::new())).unwrap();
        let r = written(first, |t, v| dp.delete_doc(args(t, v)).unwrap());
        let branch = r.branch.unwrap();
        assert!(origin_file(&repo, &branch, ".github/docs/ops/oncall.md").is_none());
    }

    /// 文書フォルダがリポジトリのルートのとき、git が `.git` とみなす名前（`git~1`）のフォルダの文書が
    /// ほかの手段で main に入っていても、関係の無い文書の add・delete と、その文書の delete ができる。
    /// 一時 index を使っていたときは、どの OS でも `read-tree` が拒んで何も書けなかった（Windows で使えない名前と同じ仕組み）。
    /// その文書に書く（update）のは、`.git` とみなされる名前を木に入れることになるので断る。
    #[test]
    fn writes_succeed_in_root_docs_dir_when_public_branch_has_dotgit_alias() {
        let repo = base_repo();
        let alias = doc("別名の手順", "ops", "git~1 の下", "本文");
        push_dotgit_alias_doc(&repo, "git~1", "x.md", &alias);
        let dp = DocsPlus::open(&Overrides {
            repo: Some(repo.clone.clone()),
            docs_dir: Some(String::new()),
        })
        .unwrap();
        let index = dp.index().unwrap();
        assert!(index.get("git~1/x.md").is_some());

        let delete = |p: &str| {
            let blob = dp.index().unwrap().get(p).unwrap().blob.clone();
            let args = |check_token, review| DeleteArgs {
                path: p.into(),
                base: blob.clone(),
                reason: Some("消す".into()),
                check_token,
                review,
                ..Default::default()
            };
            let first = dp.delete_doc(args(None, Vec::new())).unwrap();
            written(first, |t, v| dp.delete_doc(args(t, v)).unwrap())
        };

        // 関係の無い文書の delete
        let branch = delete("documents/ops/oncall.md").branch.unwrap();
        assert!(origin_file(&repo, &branch, "documents/ops/oncall.md").is_none());
        assert!(origin_file(&repo, &branch, "git~1/x.md").is_some());

        // 関係の無い文書の add
        let first = dp.add_doc(add("ops/new.md", "新しい手順")).unwrap();
        let r = written(first, |t, v| {
            let mut a = add("ops/new.md", "新しい手順");
            a.check_token = t;
            a.review = v;
            dp.add_doc(a).unwrap()
        });
        let branch = r.branch.unwrap();
        assert!(origin_file(&repo, &branch, "ops/new.md").is_some());
        assert!(origin_file(&repo, &branch, "git~1/x.md").is_some());

        // その文書の update は断る（同じパスのブランチに積むので、delete より先に試す）
        let blob = index.get("git~1/x.md").unwrap().blob.clone();
        let update = |check_token, review| UpdateArgs {
            path: "git~1/x.md".into(),
            base: blob.clone(),
            body: Some("書き換える".into()),
            reason: Some("テスト".into()),
            check_token,
            review,
            ..Default::default()
        };
        let e = match dp.update_doc(update(None, Vec::new())) {
            Ok(first) if first.status == "needs_review" => dp
                .update_doc(update(first.check_token.clone(), ok_all(&first)))
                .unwrap_err(),
            other => other.unwrap_err(),
        };
        assert_eq!(e.code, Code::InvalidArgument, "{e:?}");
        // edit_tree に届く前の文書パスの検証が、理由と次の手順（delete して別のパスで add）を出して断る
        assert!(
            e.message.contains("git が `.git` とみなす名前")
                && e.message.contains("delete してから"),
            "{e:?}"
        );

        // その文書の delete
        let branch = delete("git~1/x.md").branch.unwrap();
        assert!(origin_file(&repo, &branch, "git~1/x.md").is_none());
        assert!(origin_file(&repo, &branch, "documents/ops/oncall.md").is_some());
    }
}
