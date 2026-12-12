# #28 検索の記録: 開いた文書をローカルの orphan ブランチに記録する

- 親issue：#28
- ブランチ：`feat/28-analytics-open-log`
- 設計: 設計の相談結果（DESIGN-analytics.md）の §2〜§4。設計書は documents/SEARCH_ANALYTICS.md（4.4・4.5）

| ID | 内容 | 触るファイル | 依存 | 並列 | 状態 |
|---|---|---|---|---|---|
| T-28-1 | 記録の形（mod.rs・day.rs・log.rs と stub、lib.rs） | `src/lib.rs`, `src/analytics/*` | なし | T-28-2 と並列 | 未着手 |
| T-28-2 | git の配管（mktree_blobs・commit_tree・update_ref）・`TestRepo::with_object_format`・`WriteLock::try_acquire`・`user_slug` | `src/git.rs`, `src/write.rs` | なし | T-28-1 と並列 | 未着手 |
| T-28-3 | ローカル orphan ブランチの読み書き（store.rs） | `src/analytics/store.rs` | T-28-1, T-28-2 | 不可 | 未着手 |
| T-28-4 | 記録の入口（recorder.rs）、DocsPlus に analytics | `src/analytics/recorder.rs`, `src/app.rs` | T-28-3 | 不可 | 未着手 |
| T-28-5 | MCP・CLI の get から記録、issue のシナリオのテスト | `src/mcp.rs`, `src/main.rs`, `src/analytics/recorder.rs` | T-28-4 | 不可 | 未着手 |

完了条件は各タスクとも DESIGN-analytics.md §4 の #28 の項。どのタスクも `cargo fmt --all`・`cargo clippy --locked --all-targets -- -D warnings`・`cargo test --locked` を通す。
