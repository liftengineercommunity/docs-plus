# #31 検索の記録: 記録を main の analytics に push する

- 親issue：#31
- ブランチ：`feat/31-analytics-push-main`（`feat/28-analytics-open-log` の上に積む。#29 と並行）
- 設計: DESIGN-analytics.md の §2.4（#31）・§2.5・§2.6・§3 の 2〜3・§4。設計書は documents/SEARCH_ANALYTICS.md（4.6）

| ID | 内容 | 触るファイル | 依存 | 並列 | 状態 |
|---|---|---|---|---|---|
| T-31-1 | git の部品（tree_with_file・push・fetch_branch）とテスト道具（push_from_other・reject_pushes） | `src/git.rs` | #28 | T-31-2 と並列 | 未着手 |
| T-31-2 | push の結果のファイル（PushState・load/save・PushOutcome） | `src/analytics/push.rs` | #28 | T-31-1 と並列 | 未着手 |
| T-31-3 | main への push（手順 1〜4）と利用者名の確認 | `src/analytics/push.rs` | T-31-1, T-31-2 | 不可 | 未着手 |
| T-31-4 | 1 時間の条件と失敗の記録（analytics_after_fetch） | `src/analytics/push.rs` | T-31-3 | 不可 | 未着手 |
| T-31-5 | fetch_origin から呼ぶ（write.rs・sync.rs） | `src/write.rs`, `src/sync.rs`, `src/analytics/push.rs` | T-31-4 | 不可 | 未着手 |

完了条件は DESIGN-analytics.md §4 の #31 の項。どのタスクも fmt・clippy・test を通す。
