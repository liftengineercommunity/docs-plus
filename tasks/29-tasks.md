# #29 検索の記録: 検索から開いた文書を結びつけて記録する

- 親issue：#29
- ブランチ：`feat/29-analytics-search-open`（`feat/28-analytics-open-log` の上に積む）
- 設計: DESIGN-analytics.md の §2.4（#29）・§2.5・§4。設計書は documents/SEARCH_ANALYTICS.md（2・3 章）

| ID | 内容 | 触るファイル | 依存 | 並列 | 状態 |
|---|---|---|---|---|---|
| T-29-1 | 検索語の正規形（query_key）と結びつけ判定（LastSearch::link） | `src/analytics/link.rs` | #28 | 不可 | 未着手 |
| T-29-2 | MCP の search を覚えて get と結びつける（remember_search、record_get の SearchOpen、mcp.rs） | `src/analytics/link.rs`, `src/analytics/recorder.rs`, `src/mcp.rs` | T-29-1 | 不可 | 未着手 |

完了条件は DESIGN-analytics.md §4 の #29 の項。どのタスクも fmt・clippy・test を通す。
