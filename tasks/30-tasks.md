# #30 検索の記録: 自分の記録で検索の順位に倍率を掛ける

- 親issue：#30
- ブランチ：`feat/30-analytics-rank-boost`（`feat/29-analytics-search-open` の上に積む）
- 設計: DESIGN-analytics.md の §2.4（#30）・§2.5（ranking_signals・search）・§3 の 1 と 4・§4（#30）。設計書は documents/SEARCH_ANALYTICS.md（6.1・6.2・6.4・8 章）

| ID | 内容 | 触るファイル | 依存 | 並列 | 状態 |
|---|---|---|---|---|---|
| T-30-1 | Q・R の表と倍率（Signals、HitSignals、behavior_boost、combined_boost） | `src/analytics/signals.rs` | #29 | 不可 | 未着手 |
| T-30-2 | 検索スコアに倍率を掛ける（search_with、SearchHit.signals） | `src/search.rs` | T-30-1 | 不可 | 未着手 |
| T-30-3 | ローカル記録から表を作り MCP と CLI に出す（ranking_signals、app.rs の search、mcp.rs の説明文、main.rs の「★ N 人日」） | `src/analytics/signals.rs`, `src/app.rs`, `src/mcp.rs`, `src/main.rs` | T-30-2 | 不可 | 未着手 |
| T-30-4 | #16 の決定を設計書に書き残す | - | - | - | やらない（設計書は変えない方針。PROGRESS.md に残す） |

完了条件は DESIGN-analytics.md §4 の #30 の項。どのタスクも fmt・clippy・test を通す。
