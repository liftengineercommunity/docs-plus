# #32 検索の記録: 全員分の記録を読み込んで合算する

- 親issue：#32
- ブランチ：`feat/32-analytics-team-merge`（`feat/30-analytics-rank-boost` の上に #31 を merge してある）
- 設計: DESIGN-analytics.md の §2.4（#32）・§2.5（ranking_signals）・§2.7・§2.9・§4（#32）・§7。設計書は documents/SEARCH_ANALYTICS.md（5・6 章）

| ID | 内容 | 触るファイル | 依存 | 並列 | 状態 |
|---|---|---|---|---|---|
| T-32-1 | origin の main の全員分を読む（TeamLogs、read_team、object_at） | `src/analytics/team.rs`, `src/git.rs` | #28 | 不可 | 未着手 |
| T-32-2 | 倍率の入力を全員分＋自分の未 push 分に（ranking_signals、analytics_warnings） | `src/analytics/signals.rs`（必要なら `src/analytics/mod.rs` を除く最小限の呼び出し側） | T-32-1, #30 | 不可 | 未着手 |
| T-32-3 | 警告を status と CLI に出す | `src/analytics/status.rs`, `src/main.rs` | T-32-2, #33 | 不可 | 未着手（#33 の後） |

完了条件は DESIGN-analytics.md §4 の #32 の項。T-32-1・T-32-2 は fmt・clippy・test を通す。T-32-3 は #33 を取り込んでから別途行う。
