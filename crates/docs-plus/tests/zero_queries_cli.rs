//! `docs+ search` が 0 件だった語を、人間の記録として残す。

mod common;

use common::Sandbox;
use serde_json::Value;

fn sandbox_with_a_doc() -> Sandbox {
    let sb = Sandbox::repo("main");
    sb.write(
        "documents/ops/oncall.md",
        "---\ntitle: 当番\ntags: [ops]\nsummary: 夜間の当番\n---\n夜間\n",
    );
    sb.commit("docs");
    sb.add_origin("main");
    sb
}

fn today_human(sb: &Sandbox) -> Value {
    let log: Value =
        serde_json::from_str(&sb.git(&["show", "docs-plus-analytics:Test-User.json"])).unwrap();
    let days = log["days"].as_object().unwrap();
    assert_eq!(days.len(), 1, "{log}");
    days.values().next().unwrap()["human"].clone()
}

/// 他の人が `ago` 日前に 0 件で探した語の記録を、origin の main に載せる。
fn push_team_record(sb: &Sandbox, user: &str, query: &str, ago: i64) {
    use docs_plus::analytics::day::{day_index, day_key};
    let day = day_key(day_index(docs_plus::state::now_ms()) - ago);
    let log = serde_json::json!({
        "schema": 1,
        "user": user,
        "days": { day: { "human": { "zero": [query] } } },
    });
    sb.write(
        &format!(".docs-plus/analytics/{user}.json"),
        &log.to_string(),
    );
    sb.commit(&format!("analytics {user}"));
    sb.git(&["push", "-q", "origin", "main"]);
}

#[test]
fn cli_status_lists_words_with_no_hits_searched_by_two_people_on_the_last_lines() {
    use docs_plus::analytics::WINDOW_DAYS;
    use docs_plus::analytics::signals::{ZERO_QUERY_MIN_PERSON_DAYS, ZERO_QUERY_MIN_USERS};
    let sb = sandbox_with_a_doc();

    // 1 人日だけ（1 人）では見出しも出ない
    push_team_record(&sb, "alice", "カナリア", 1);
    let one = sb.docs_plus(&["status"]);
    assert_eq!(one.code, Some(0), "{}", one.stderr);
    assert!(!one.stdout.contains("0 件だった語"), "{}", one.stdout);

    // 別の人が別の日に探すと、2 人・2 人日になって、status の末尾に出る
    push_team_record(&sb, "bob", "カナリア", 2);
    let two = sb.docs_plus(&["status"]);
    assert_eq!(two.code, Some(0), "{}", two.stderr);
    let lines: Vec<&str> = two.stdout.lines().collect();
    assert_eq!(
        lines[lines.len() - 2..],
        [
            format!(
                "探されているのに 0 件だった語（直近 {WINDOW_DAYS} 日・{ZERO_QUERY_MIN_USERS} 人以上・{ZERO_QUERY_MIN_PERSON_DAYS} 人日以上）:"
            ),
            "  カナリア（2 人日）".to_string(),
        ],
        "{}",
        two.stdout
    );
}

#[test]
fn cli_search_with_no_hits_records_the_query_and_a_hit_records_nothing() {
    let sb = sandbox_with_a_doc();

    let hit = sb.docs_plus(&["search", "夜間"]);
    assert_eq!(hit.code, Some(0), "{}", hit.stderr);
    assert!(
        sb.git(&["branch", "--list", "docs-plus-analytics"])
            .is_empty(),
        "当たる検索では記録の枝を作らない"
    );

    let miss = sb.docs_plus(&["search", "展開", "カナリア"]);
    assert_eq!(miss.code, Some(0), "{}", miss.stderr);
    assert!(
        miss.stdout.contains("一致する文書がありません"),
        "{}",
        miss.stdout
    );
    assert_eq!(
        today_human(&sb)["zero"],
        serde_json::json!(["カナリア 展開"])
    );

    // 1 人日では一覧に出ない
    let status = sb.docs_plus(&["status"]);
    assert_eq!(status.code, Some(0), "{}", status.stderr);
    assert!(!status.stdout.contains("0 件だった語"), "{}", status.stdout);
}
