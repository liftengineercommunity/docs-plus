//! `docs-plus` コマンド（SPEC の `docs+`）。人間も AI と同じ索引を、同じ「概要 → 本文」の流れで探せる（SPEC 5.2）。

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use docs_plus::app::{AsOf, DocsPlus, iso8601};
use docs_plus::config::Overrides;
use docs_plus::docs::GetParams;
use docs_plus::search::{Filters, ListParams, Rank, SearchParams, Sort};
use docs_plus::text::Segment;

#[derive(Parser)]
#[command(
    name = "docs-plus",
    version,
    about = "docs+: AI が書き、AI が守る、チームの知識の検索と保守"
)]
struct Cli {
    /// 知識を置いたリポジトリ（省略するとカレントディレクトリを含むリポジトリ）
    #[arg(long, global = true)]
    repo: Option<PathBuf>,
    /// 文書フォルダ（リポジトリのルートから。省略すると .docs-plus/config.toml、無ければ documents/ か Documents/）
    #[arg(long, global = true)]
    docs_dir: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args)]
struct FilterArgs {
    /// このタグを含む文書に絞る（複数可）
    #[arg(long = "tag")]
    tags: Vec<String>,
    /// このフォルダ以下に絞る（例: ops）
    #[arg(long)]
    folder: Option<String>,
    /// status: archived の文書も含める
    #[arg(long)]
    include_archived: bool,
    #[arg(long)]
    limit: Option<usize>,
    #[arg(long)]
    offset: Option<usize>,
}

impl FilterArgs {
    fn into_filters(self) -> Filters {
        Filters {
            tags: self.tags,
            folder: self.folder,
            include_archived: self.include_archived,
            limit: self.limit,
            offset: self.offset,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// 導入する: 設定ファイルを作り、前提（コミット・公開ブランチ・origin）を確かめて手順を案内し、MCP と監査の設定例を表示する
    Init,
    /// 文書を検索する（空白区切りは AND。`[api]` はタグでの絞り込み）
    Search {
        query: Vec<String>,
        #[command(flatten)]
        filters: FilterArgs,
        /// 期間の重みを使わず、一致の強さだけで並べる
        #[arg(long)]
        relevance: bool,
        #[arg(long)]
        json: bool,
    },
    /// 文書の一覧
    List {
        #[command(flatten)]
        filters: FilterArgs,
        /// 更新が新しい順に並べる（既定はパス順）
        #[arg(long)]
        newest: bool,
        #[arg(long)]
        json: bool,
    },
    /// 文書の本文を読む
    Get {
        #[arg(required = true)]
        paths: Vec<String>,
        /// コミット・ブランチ（省略すると公開ブランチ）
        #[arg(long = "ref")]
        git_ref: Option<String>,
        /// この見出しの節だけを読む
        #[arg(long)]
        section: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// 状態（鮮度・文書数・食い違い・自分のブランチ）
    Status {
        #[arg(long)]
        json: bool,
    },
    /// 機械的な監査。問題があれば終了コード 1（PR の CI で使う）
    Audit {
        /// 調べる ref（既定は HEAD。CI ではその PR の版を調べる）
        #[arg(long = "ref", default_value = "HEAD")]
        git_ref: String,
        #[arg(long)]
        json: bool,
    },
    /// ローカルの公開ブランチを origin に ff-only で追いつかせる（作業ブランチと作業ツリーには触らない）
    Sync {
        /// 進められるかを調べるだけで、進めない
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
    },
    /// 文書にスターを付ける（自分用の目印。ローカルの状態 DB に持つ）
    Star {
        /// 文書フォルダからの相対パス（例: ops/oncall.md）
        path: String,
        #[arg(long)]
        json: bool,
    },
    /// 文書のスターを外す
    Unstar {
        /// 文書フォルダからの相対パス（例: ops/oncall.md）
        path: String,
        #[arg(long)]
        json: bool,
    },
    /// 自分が付けたスターの一覧（付けた時刻が新しい順）
    Stars {
        #[arg(long)]
        json: bool,
    },
    /// MCP サーバー（stdio）を起動する。AI クライアントから子プロセスとして起動する
    Mcp,
}

fn print_as_of(a: &AsOf) {
    let commit = a
        .commit
        .as_deref()
        .map(|c| &c[..c.len().min(7)])
        .unwrap_or("なし");
    let fetched = match (a.fetch_status, &a.fetched_at) {
        ("not_yet", _) => "fetch 未実行".to_string(),
        ("ok", Some(t)) => format!("最終 fetch {t}"),
        (_, t) => format!(
            "fetch 失敗 {}（{}）",
            t.as_deref().unwrap_or(""),
            a.fetch_error.as_deref().unwrap_or("")
        ),
    };
    eprintln!(
        "[{} @ {commit} / {fetched}]",
        a.ref_name.as_deref().unwrap_or("公開ブランチなし")
    );
}

/// 「★ N 人日」（直近 30 日に開いた人日が 0 より大きいときだけ。先頭に空白 2 つを付ける）。
fn star_label(signals: Option<&docs_plus::analytics::signals::HitSignals>) -> String {
    match signals {
        Some(s) if s.reads_30d > 0.0 => {
            // 人日は 0.5 刻みなので、小数 1 桁に丸めれば 2 → "2"、0.5 → "0.5" と出る。
            format!("  ★ {} 人日", (s.reads_30d * 10.0).round() / 10.0)
        }
        _ => String::new(),
    }
}

/// `docs+ status` の「origin が先にある」行。文書が変わっていない先行（検索の記録の push など）では、
/// 取り込みを勧めない。勧めると、記録を push するたびに全員へ出る。
fn origin_ahead_lines(branch: &str, a: &docs_plus::sync::OriginAhead) -> Vec<String> {
    let mut lines = Vec::new();
    if a.doc_commits > 0 {
        lines.push(format!(
            "origin の {branch} がローカルより {} コミット先にあります（うち文書の変更 {} 件）。sync で取り込めます",
            a.commits, a.doc_commits
        ));
    }
    if a.local_only_commits > 0 {
        lines.push(format!(
            "ローカルの {branch} に origin に無いコミットが {} 件あります（sync は止まります）",
            a.local_only_commits
        ));
    }
    lines
}

/// `docs+ status` の「検索の記録」の行。失敗のときは理由と、記録がローカルに残っていることを出す。
fn analytics_lines(a: &docs_plus::analytics::status::AnalyticsStatus) -> Vec<String> {
    let unpushed = match a.unpushed {
        Some(n) => format!("未 push {n} 件"),
        None => "未 push 件数は数えられません".to_string(),
    };
    let last = a.last_push_at.as_deref().unwrap_or("なし");
    let mut lines = if !a.enabled {
        vec!["検索の記録: 取っていません（[user] analytics = false）".to_string()]
    } else if a.pushing {
        // 前回の結果（失敗が残っていることがある）は、いまの push で変わりうるので出さない
        vec!["検索の記録: 送信中です（結果は次の status に出ます）".to_string()]
    } else {
        match a.last_push_status {
            "ok" => vec![format!(
                "検索の記録: push 成功（最後に push: {last} / {unpushed}）"
            )],
            "failed" => vec![
                format!(
                    "検索の記録: push に失敗しています（{}）",
                    a.last_push_error.as_deref().unwrap_or("理由は不明")
                ),
                format!(
                    "  記録はローカルに残っています。検索・閲覧のときの fetch や、文書の追加・更新・削除・sync のときに、前回に送ろうとしてから 1 時間たっていれば送り直します（最後に試した時刻: {} / 最後に push できた時刻: {last} / {unpushed}）",
                    a.last_attempt_at.as_deref().unwrap_or("不明")
                ),
            ],
            _ => vec![format!("検索の記録: まだ push していません（{unpushed}）")],
        }
    };
    lines.extend(a.warnings.iter().map(|w| format!("  警告: {w}")));
    lines
}

/// `docs+ status` の「探されているのに 0 件だった語」の行。無ければ空。
fn knowledge_gap_lines(gaps: &[docs_plus::analytics::signals::ZeroQuery]) -> Vec<String> {
    use docs_plus::analytics::WINDOW_DAYS;
    use docs_plus::analytics::signals::{ZERO_QUERY_MIN_PERSON_DAYS, ZERO_QUERY_MIN_USERS};
    if gaps.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![format!(
        "探されているのに 0 件だった語（直近 {WINDOW_DAYS} 日・{ZERO_QUERY_MIN_USERS} 人以上・{ZERO_QUERY_MIN_PERSON_DAYS} 人日以上）:"
    )];
    lines.extend(gaps.iter().map(|z| {
        format!(
            "  {}（{} 人日）",
            docs_plus::analytics::status::one_line(&z.query),
            z.person_days
        )
    }));
    lines
}

/// 記録の結果を片づける。保留になったときは、CLI は終わると保留が消えるので書き切るまで待つ（`settle_record`）。
/// 書けなくても検索・閲覧の結果と終了コードは変えない。CLI には tracing の購読が無いので、書けなかったことは
/// stderr に 1 行出す（黙って消すと、記録されたと思い込む）。
fn settle_record(dp: &DocsPlus, outcome: docs_plus::analytics::recorder::RecordOutcome, now: i64) {
    use docs_plus::analytics::recorder::RecordOutcome;
    match dp.settle_record(outcome, docs_plus::analytics::RECORD_SETTLE_WAIT, now) {
        RecordOutcome::Failed(msg) => eprintln!("docs+: 検索の記録に失敗しました: {msg}"),
        RecordOutcome::Deferred => {
            eprintln!("docs+: 検索の記録を書けませんでした（別の docs+ がロックを持っています）");
        }
        _ => {}
    }
}

/// `docs+ search` が stderr に出す警告の行（1 件 1 行）。
fn warning_lines(warnings: &[String]) -> Vec<String> {
    warnings
        .iter()
        .map(|w| format!("docs+: 警告: {}", docs_plus::analytics::status::one_line(w)))
        .collect()
}

fn render_excerpt(segs: &[Segment]) -> String {
    use std::io::IsTerminal;
    let bold = std::io::stdout().is_terminal();
    segs.iter()
        .map(|s| {
            if s.hit && bold {
                format!("\x1b[1m{}\x1b[0m", s.text)
            } else {
                s.text.clone()
            }
        })
        .collect()
}

fn json<T: serde::Serialize>(value: &T, as_of: &AsOf) -> anyhow::Result<()> {
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({ "as_of": as_of, "result": value }))?
    );
    Ok(())
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let overrides = Overrides {
        repo: cli.repo,
        docs_dir: cli.docs_dir,
    };
    if let Command::Init = cli.command {
        let report = docs_plus::init::run(&overrides)?;
        print!("{}", docs_plus::init::render(&report));
        println!("\nMCP を登録する（Claude Code）\n\nclaude mcp add docs-plus -- docs-plus mcp");
        println!(
            "\n.mcp.json の設定例\n\n{}",
            include_str!("init-examples/mcp.json").trim_end()
        );
        println!("\n対象のリポジトリを固定するには --repo を指定します。");
        println!("  コマンド: docs-plus mcp --repo /path/to/repo");
        println!("  JSON の args: [\"mcp\", \"--repo\", \"/path/to/repo\"]");
        println!(
            "\nPR で監査を実行するには、以下を .github/workflows/docs-plus-audit.yml に置いてください。\n\
             push の対象は公開ブランチ（{branch}）にしています。GitHub の既定ブランチと違うときは、既定ブランチに合わせてください。\n\n{}",
            docs_plus::init::audit_workflow(&report.public_branch).trim_end(),
            branch = report.public_branch,
        );
        return Ok(ExitCode::SUCCESS);
    }
    if let Command::Mcp = cli.command {
        docs_plus::mcp::serve(overrides)?;
        return Ok(ExitCode::SUCCESS);
    }
    let dp = DocsPlus::open(&overrides)?;
    match cli.command {
        Command::Search {
            query,
            filters,
            relevance,
            json: as_json,
        } => {
            let p = SearchParams {
                query: query.join(" "),
                filters: filters.into_filters(),
                rank: if relevance {
                    Rank::Relevance
                } else {
                    Rank::Default
                },
            };
            let (r, as_of) = dp.search(&p)?;
            // 全員分の記録で読めなかった人の警告。stdout・終了コードは変えず、stderr に 1 行ずつ出す。
            for line in warning_lines(&dp.analytics_warnings()) {
                eprintln!("{line}");
            }
            if as_json {
                json(&r, &as_of)?;
            } else {
                print_as_of(&as_of);
                if r.hits.is_empty() {
                    println!("一致する文書がありません");
                }
                for (i, h) in r.hits.iter().enumerate() {
                    println!(
                        "{:>2}. {}  {}{}{}",
                        r.offset + i + 1,
                        h.doc.title,
                        h.doc.path,
                        if h.doc.archived { "（archived）" } else { "" },
                        star_label(h.signals.as_ref())
                    );
                    if !h.doc.tags.is_empty() || !h.doc.summary.is_empty() {
                        println!("    [{}] {}", h.doc.tags.join(", "), h.doc.summary);
                    }
                    if !h.excerpt.is_empty() {
                        println!("    {}", render_excerpt(&h.excerpt));
                    }
                }
                if let Some(next) = r.next_offset {
                    println!("（続きは --offset {next}）");
                }
            }
            // 0 件だった語の記録。結果を出したあとに書く。0 件でない検索は何も書かないので、
            // push の終わりは先に待たない（保留になったときだけ settle_record が待つ）。
            let _ = std::io::Write::flush(&mut std::io::stdout());
            let now = docs_plus::state::now_ms();
            settle_record(
                &dp,
                dp.record_zero(docs_plus::analytics::Actor::Human, &p, &r, now),
                now,
            );
        }
        Command::List {
            filters,
            newest,
            json: as_json,
        } => {
            let p = ListParams {
                filters: filters.into_filters(),
                sort: if newest { Sort::Newest } else { Sort::Path },
            };
            let (r, as_of) = dp.list(&p)?;
            if as_json {
                json(&r, &as_of)?;
            } else {
                print_as_of(&as_of);
                for d in &r.docs {
                    let updated = d
                        .updated_at
                        .map(|t| iso8601(t * 1000)[..10].to_string())
                        .unwrap_or_default();
                    println!(
                        "{}  {}  {}  [{}]",
                        d.path,
                        updated,
                        d.title,
                        d.tags.join(", ")
                    );
                }
                if let Some(next) = r.next_offset {
                    println!("（続きは --offset {next}）");
                }
            }
        }
        Command::Get {
            paths,
            git_ref,
            section,
            json: as_json,
        } => {
            let p = GetParams {
                paths,
                git_ref,
                section,
                force: true,
                ..Default::default()
            };
            let (r, as_of) = dp.get(&p)?;
            if as_json {
                json(&r, &as_of)?;
            } else {
                print_as_of(&as_of);
                for d in &r.docs {
                    println!("# {}  ({})", d.summary.title, d.summary.path);
                    println!("tags: {} / blob: {}", d.summary.tags.join(", "), d.blob);
                    if !d.related.is_empty() {
                        let rel: Vec<&str> = d.related.iter().map(|r| r.path.as_str()).collect();
                        println!("related: {}", rel.join(", "));
                    }
                    println!("\n{}\n", d.body.trim());
                }
                for m in &r.missing {
                    println!("見つかりません: {m}");
                }
                for n in &r.notes {
                    println!("注意: {n}");
                }
            }
            let _ = std::io::Write::flush(&mut std::io::stdout());
            // 開いた文書の記録。結果を先に出してから記録する（ロック待ちで表示が遅れないように）。
            let now = docs_plus::state::now_ms();
            settle_record(
                &dp,
                dp.record_get(docs_plus::analytics::Actor::Human, &p, &r, now),
                now,
            );
        }
        Command::Status { json: as_json } => {
            let (s, as_of) = dp.status()?;
            if as_json {
                json(&s, &as_of)?;
            } else {
                print_as_of(&as_of);
                println!("リポジトリ: {}", s.repo);
                println!("文書フォルダ: {}/（{}）", s.docs_dir, s.docs_dir_source);
                println!("公開ブランチ: {} / 利用者: {}", s.public_branch, s.user);
                if s.config_files.is_empty() {
                    let [shared, local] = dp.config_file_paths();
                    println!(
                        "設定ファイル: なし（{} / {}）",
                        shared.display(),
                        local.display()
                    );
                } else {
                    println!("設定ファイル: {}", s.config_files.join(" / "));
                }
                if let Some(a) = &s.origin_ahead {
                    for line in origin_ahead_lines(&s.public_branch, a) {
                        println!("{line}");
                    }
                }
                println!(
                    "文書: {} 件（問題あり {} / archived {} / .docsplusignore {} / 読めない {}）",
                    s.docs.total,
                    s.docs.with_issues,
                    s.docs.archived,
                    s.docs.ignored,
                    s.docs.skipped
                );
                println!("未解決の食い違い: {} 件", s.open_conflicts.len());
                for c in &s.open_conflicts {
                    println!(
                        "  #{} {} <-> {}: {}",
                        c.id, c.path_new, c.path_old, c.description
                    );
                }
                let b = &s.my_branches;
                println!(
                    "自分のブランチ: 未 push {} / レビュー待ち {} / マージ済み {} / 取り込み済み {}",
                    b.local_only, b.pushed, b.merged_on_origin, b.synced
                );
                for br in &b.branches {
                    println!(
                        "  {} {}{}",
                        br.stage,
                        br.branch,
                        br.pr_url
                            .as_deref()
                            .map(|u| format!("  {u}"))
                            .unwrap_or_default()
                    );
                }
                for line in analytics_lines(&s.analytics)
                    .into_iter()
                    .chain(knowledge_gap_lines(&s.knowledge_gaps))
                {
                    println!("{line}");
                }
            }
        }
        Command::Audit {
            git_ref,
            json: as_json,
        } => {
            let (r, as_of) = dp.audit(Some(&git_ref))?;
            if as_json {
                json(&r, &as_of)?;
            } else {
                println!("{} 件の文書を調べました（{git_ref}）", r.doc_count);
                for f in &r.findings {
                    if f.path.is_empty() {
                        println!("[{}] {}", f.kind, f.message);
                    } else {
                        println!("[{}] {}: {}", f.kind, f.path, f.message);
                    }
                }
                if r.ok() {
                    println!("問題はありません");
                } else {
                    println!("{} 件の問題があります", r.findings.len());
                }
            }
            if !r.ok() {
                return Ok(ExitCode::from(1));
            }
        }
        Command::Sync {
            dry_run,
            json: as_json,
        } => {
            let r = dp.sync(dry_run)?;
            let idx = dp.index()?;
            let as_of = dp.as_of(&idx)?;
            if as_json {
                json(&r, &as_of)?;
            } else {
                print_as_of(&as_of);
                let short = |o: &str| o.chars().take(8).collect::<String>();
                let from = r
                    .from
                    .as_deref()
                    .map(short)
                    .unwrap_or_else(|| "なし".into());
                match r.status {
                    "up_to_date" => println!("ローカルの公開ブランチは origin と同じです"),
                    "dry_run" => println!(
                        "{} → {} に進められます（{} コミット・うち文書の変更 {} 件・{}）",
                        from,
                        short(&r.to),
                        r.ahead.commits,
                        r.ahead.doc_commits,
                        r.method
                    ),
                    _ => println!(
                        "{} → {} に進めました（{} コミット・うち文書の変更 {} 件）",
                        from,
                        short(&r.to),
                        r.ahead.commits,
                        r.ahead.doc_commits
                    ),
                }
            }
        }
        Command::Star {
            path,
            json: as_json,
        } => {
            let (r, as_of) = dp.star(&path)?;
            if as_json {
                json(&r, &as_of)?;
            } else if r.already_starred {
                println!("すでにスターが付いています: {}（{}）", r.path, r.starred_at);
            } else {
                println!("スターを付けました: {}", r.path);
            }
        }
        Command::Unstar {
            path,
            json: as_json,
        } => {
            let (r, as_of) = dp.unstar(&path)?;
            if as_json {
                json(&r, &as_of)?;
            } else if r.removed {
                println!("スターを外しました: {}", r.path);
            } else {
                println!("スターは付いていません: {}", r.path);
            }
        }
        Command::Stars { json: as_json } => {
            let (r, as_of) = dp.stars()?;
            if as_json {
                json(&r, &as_of)?;
            } else {
                print_as_of(&as_of);
                if r.stars.is_empty() {
                    println!("スターはありません");
                }
                for s in &r.stars {
                    match &s.doc {
                        Some(d) => println!("{}  {}  {}", s.starred_at, s.path, d.title),
                        None => println!(
                            "{}  {}  （公開ブランチにありません。docs-plus unstar で外せます）",
                            s.starred_at, s.path
                        ),
                    }
                }
            }
        }
        Command::Init => unreachable!(),
        Command::Mcp => unreachable!(),
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("docs+: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use docs_plus::analytics::signals::HitSignals;
    use docs_plus::analytics::status::AnalyticsStatus;
    use docs_plus::sync::OriginAhead;

    fn sig(reads_30d: f64) -> HitSignals {
        HitSignals {
            query_opens: 0.0,
            reads_30d,
        }
    }

    fn status(last_push_status: &'static str) -> AnalyticsStatus {
        AnalyticsStatus {
            enabled: true,
            last_push_at: None,
            last_push_status,
            last_push_error: None,
            last_attempt_at: None,
            pushing: false,
            unpushed: Some(0),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn star_label_shows_person_days_only_when_positive() {
        assert_eq!(star_label(Some(&sig(0.5))), "  ★ 0.5 人日");
        assert_eq!(star_label(Some(&sig(1.0))), "  ★ 1 人日");
        assert_eq!(star_label(Some(&sig(12.5))), "  ★ 12.5 人日");
        assert_eq!(star_label(Some(&sig(0.0))), "");
        assert_eq!(star_label(None), "");
    }

    #[test]
    fn analytics_lines_not_yet() {
        let mut a = status("not_yet");
        a.unpushed = Some(3);
        assert_eq!(
            analytics_lines(&a),
            vec!["検索の記録: まだ push していません（未 push 3 件）"]
        );
        // 初めての利用者の最初の get のあと（送る記録が無いまま、記録が 1 件増えた）
        a.unpushed = Some(1);
        assert_eq!(
            analytics_lines(&a),
            vec!["検索の記録: まだ push していません（未 push 1 件）"]
        );
    }

    fn ahead(commits: usize, doc_commits: usize, local_only_commits: usize) -> OriginAhead {
        OriginAhead {
            commits,
            doc_commits,
            local_only_commits,
        }
    }

    #[test]
    fn origin_ahead_lines_stay_silent_for_commits_that_do_not_touch_documents() {
        assert!(origin_ahead_lines("main", &ahead(0, 0, 0)).is_empty());
        assert!(origin_ahead_lines("main", &ahead(3, 0, 0)).is_empty());
    }

    #[test]
    fn origin_ahead_lines_advise_sync_when_documents_changed() {
        assert_eq!(
            origin_ahead_lines("main", &ahead(3, 1, 0)),
            vec![
                "origin の main がローカルより 3 コミット先にあります（うち文書の変更 1 件）。sync で取り込めます"
            ]
        );
    }

    #[test]
    fn origin_ahead_lines_report_local_only_commits_even_without_document_changes() {
        assert_eq!(
            origin_ahead_lines("main", &ahead(1, 0, 2)),
            vec!["ローカルの main に origin に無いコミットが 2 件あります（sync は止まります）"]
        );
    }

    #[test]
    fn analytics_lines_ok_has_time() {
        let mut a = status("ok");
        a.last_push_at = Some("2026-12-11T12:00:00Z".into());
        assert_eq!(
            analytics_lines(&a),
            vec!["検索の記録: push 成功（最後に push: 2026-12-11T12:00:00Z / 未 push 0 件）"]
        );
    }

    #[test]
    fn analytics_lines_failed_has_reason_and_local_note() {
        let mut a = status("failed");
        a.last_push_error = Some("権限がありません".into());
        a.last_attempt_at = Some("2026-12-11T13:00:00Z".into());
        a.unpushed = Some(2);
        assert_eq!(
            analytics_lines(&a),
            vec![
                "検索の記録: push に失敗しています（権限がありません）",
                "  記録はローカルに残っています。検索・閲覧のときの fetch や、文書の追加・更新・削除・sync のときに、前回に送ろうとしてから 1 時間たっていれば送り直します（最後に試した時刻: 2026-12-11T13:00:00Z / 最後に push できた時刻: なし / 未 push 2 件）",
            ]
        );
    }

    #[test]
    fn analytics_lines_while_pushing_do_not_show_the_previous_failure() {
        let mut a = status("failed");
        a.last_push_error = Some("権限がありません".into());
        a.last_attempt_at = Some("2026-12-11T13:00:00Z".into());
        a.pushing = true;
        a.unpushed = None;
        assert_eq!(
            analytics_lines(&a),
            vec!["検索の記録: 送信中です（結果は次の status に出ます）"]
        );
    }

    #[test]
    fn analytics_lines_show_warnings() {
        let mut a = status("not_yet");
        a.unpushed = None;
        a.warnings = vec![
            "未 push の件数を数えられません（origin に公開ブランチ main がありません）".into(),
        ];
        assert_eq!(
            analytics_lines(&a),
            vec![
                "検索の記録: まだ push していません（未 push 件数は数えられません）",
                "  警告: 未 push の件数を数えられません（origin に公開ブランチ main がありません）",
            ]
        );
    }

    #[test]
    fn analytics_lines_show_warnings_one_line_each() {
        let mut a = status("ok");
        a.warnings = vec![
            "bob.json を読めないため、bob の記録は使いません".into(),
            "carol.json を読めません".into(),
        ];
        let lines = analytics_lines(&a);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[1].contains("bob.json"), "{lines:?}");
        assert!(lines[2].contains("carol.json"), "{lines:?}");
        // 警告が無ければ増えない
        assert_eq!(analytics_lines(&status("ok")).len(), 1);
        // opt-out では analytics_status が全員分の警告を作らない（warnings が空）ので、行も増えない
        let mut off = status("ok");
        off.enabled = false;
        assert_eq!(analytics_lines(&off).len(), 1);
    }

    #[test]
    fn warning_lines_are_single_lines_for_stderr() {
        let lines = warning_lines(&["bob.json を読めません\n（{ broken\r\n）".to_string()]);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("docs+: 警告: bob.json"), "{lines:?}");
        assert!(!lines[0].contains('\n') && !lines[0].contains('\r'));
        assert!(warning_lines(&[]).is_empty());
        // 双方向制御・書式文字・行/段落区切りも空白になる
        let w = "a\u{202E}b\u{2066}c\u{2069}d\u{200B}e\u{2028}f\u{2029}g\u{FEFF}h".to_string();
        let lines = warning_lines(&[w]);
        assert_eq!(lines[0], "docs+: 警告: a b c d e f g h");
    }

    #[test]
    fn analytics_lines_disabled_and_uncountable() {
        let mut a = status("not_yet");
        a.enabled = false;
        assert_eq!(
            analytics_lines(&a),
            vec!["検索の記録: 取っていません（[user] analytics = false）"]
        );
        let mut b = status("ok");
        b.last_push_at = Some("2026-12-11T12:00:00Z".into());
        b.unpushed = None;
        assert_eq!(
            analytics_lines(&b),
            vec![
                "検索の記録: push 成功（最後に push: 2026-12-11T12:00:00Z / 未 push 件数は数えられません）"
            ]
        );
    }

    #[test]
    fn knowledge_gap_lines_list_queries_with_person_days() {
        use docs_plus::analytics::signals::ZeroQuery;
        let gaps = vec![
            ZeroQuery {
                query: "カナリア".into(),
                person_days: 2.0,
            },
            ZeroQuery {
                query: "夜間\u{1b}[31m".into(),
                person_days: 2.5,
            },
        ];
        assert_eq!(
            knowledge_gap_lines(&gaps),
            vec![
                "探されているのに 0 件だった語（直近 30 日・2 人以上・2 人日以上）:",
                "  カナリア（2 人日）",
                "  夜間 [31m（2.5 人日）",
            ]
        );
        // 無ければ見出しも出さない
        assert!(knowledge_gap_lines(&[]).is_empty());
    }
}
