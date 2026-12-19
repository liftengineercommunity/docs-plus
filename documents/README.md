---
title: documents/ の案内
tags: [docs+, 案内]
summary: documents/ の各文書の役割（今の正・手順書・決定の記録・図・経緯）と読む順をまとめる。
related: [SPEC.md, OPEN_DECISIONS.md]
---

# documents/

docs+ の設計書と、決めたことの記録です。どれが今の正で、どれが経緯や提案なのかを、ここにまとめます。

## 今の正（設計書）

実装と食い違ったら、実装に合わせて直すか、食い違いを issue にします。

| 文書 | 中身 |
|---|---|
| [SPEC.md](SPEC.md) | 仕様の正本。原則・構成要素・段階計画・用語集 |
| [MCP_DESIGN.md](MCP_DESIGN.md) | AI 向けの口（MCP サーバー）。ツール・応答・書く前の確認・食い違いの判断 |
| [DB_DESIGN.md](DB_DESIGN.md) | ローカルの状態（SQLite）と、データの置き場所の一覧。DDL は [db_schema.sql](db_schema.sql) と [db_migration_2.sql](db_migration_2.sql)（実装がそのまま流す） |
| [SEARCH_ANALYTICS.md](SEARCH_ANALYTICS.md) | 検索の行動の記録と、検索の順位への反映 |

## 手順書

| 文書 | 中身 |
|---|---|
| [GETTING-STARTED.md](GETTING-STARTED.md) | docs+ を自分のリポジトリで使い始める手順（導入から、アプリ・コマンド・Claude Code での使い方まで） |
| [RELEASE-MACOS.md](RELEASE-MACOS.md) | Mac 版をビルドして GitHub Release で公開する手順（メンテナー向け） |

## 決めたことの記録

| 文書 | 中身 |
|---|---|
| [OPEN_DECISIONS.md](OPEN_DECISIONS.md) | 実装の前に決めたことと、その理由。設計書の「なぜ」はここを見る |
| [SPEC_DIFF.md](SPEC_DIFF.md) | 人間向けの画面について、SPEC に無かったものと、その採否。検討に使ったモックとの差分の記録でもある |

## 図

| 文書 | 中身 |
|---|---|
| [USE-CASE-SYSTEM-FLOW-DIAGRAM.md](USE-CASE-SYSTEM-FLOW-DIAGRAM.md) | 書く・確認する・取り込む・探すの流れを 1 枚にした概要図。最初に見る |
| [USE-CASE-DIAGRAM.md](USE-CASE-DIAGRAM.md) | 誰が何のために使うかの、場面ごとのユースケース図 |
| [DOCS-PLUS-SEARCH-ELEMENTS.md](DOCS-PLUS-SEARCH-ELEMENTS.md) | デスクトップ画面の検索の要素一覧 |

## 経緯・提案（今の正ではない）

| 文書 | 中身 |
|---|---|
| [NORMALIZATION.md](NORMALIZATION.md) | 文書のデータを第3正規形にした初期の検討。今の論理モデルは DB_DESIGN.md |
| [FEATURE_PROPOSALS.md](FEATURE_PROPOSALS.md) | 知識保守のための追加機能の提案。実装時期は未定 |

## 読む順

1. USE-CASE-SYSTEM-FLOW-DIAGRAM.md で全体の流れをつかむ
2. SPEC.md の 1〜5 章
3. 触るところに応じて MCP_DESIGN.md・DB_DESIGN.md・SEARCH_ANALYTICS.md
4. 「なぜこうなっているか」は OPEN_DECISIONS.md
