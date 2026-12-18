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
