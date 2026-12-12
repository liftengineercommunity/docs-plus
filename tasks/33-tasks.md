# #33 検索の記録: push の状況を status に出す

- 親issue：#33
- ブランチ：`feat/33-analytics-push-status`（`feat/31-analytics-push-main` の上に積む。#30 と並行）
- 設計: DESIGN-analytics.md の §2.4（#33）・§2.9・§2.10・§4・§7。設計書は documents/SEARCH_ANALYTICS.md（4.6）

| ID | 内容 | 触るファイル | 依存 | 並列 | 状態 |
|---|---|---|---|---|---|
| T-33-1 | status の analytics の節（AnalyticsStatus・analytics_status） | `src/analytics/status.rs` | #31 | 不可 | 未着手 |
| T-33-2 | MCP の status と docs+ status に出す | `src/app.rs`, `src/mcp.rs`, `src/main.rs` | T-33-1 | 不可 | 未着手 |

完了条件は DESIGN-analytics.md §4 の #33 の項。どのタスクも fmt・clippy・test を通す。
