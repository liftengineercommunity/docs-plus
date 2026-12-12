# docs-plus
CIRCLE BATTLE STAGE

docs+ は、リポジトリの中の文書（`documents/` の Markdown）を、AI と人間が同じ索引で探し、AI が書き、AI が重複・食い違いに気づくための道具です。
正本は GitHub の公開ブランチで、書いたものは PR でレビューされてから正本になります。

- 仕様: [documents/SPEC.md](documents/SPEC.md)／MCP: [documents/MCP_DESIGN.md](documents/MCP_DESIGN.md)／決めたこと: [documents/DECISIONS.md](documents/DECISIONS.md)

## ビルド

```sh
make build            # target/debug/docs-plus
make release          # target/release/docs-plus
```

## 使い方（人間）

リポジトリの中で実行します（`--repo` で別のリポジトリも指定できます）。

```sh
docs-plus status                       # 鮮度・文書数・未解決の食い違い・自分のブランチ
docs-plus search デプロイ 手順          # 空白区切りは AND
docs-plus search 決済 [api]             # [ラベル] はタグでの絞り込み
docs-plus list --newest                # 更新が新しい順の一覧
docs-plus get ops/oncall.md --section 連絡
docs-plus audit                        # 作法・リンク切れ・表記ゆれ。問題があれば終了コード 1
```

どのコマンドも `--json` で MCP と同じ形（`as_of` と `result`）を出します。

## 使い方（AI / MCP）

AI クライアントに stdio の MCP サーバーとして登録します。例（Claude Code）:

```sh
claude mcp add docs-plus -- /path/to/docs-plus mcp
```

リポジトリのルートで起動されれば、そのリポジトリの文書を読みます。ツールは `search` / `list` / `get` / `status` / `audit` / `add` / `update` / `delete` / `report_conflict` / `resolve_conflict` / `list_conflicts` です（[MCP_DESIGN.md](documents/MCP_DESIGN.md) 2章）。

書き込み（`add` / `update` / `delete`）は、作業ツリーと今いるブランチには触りません。fetch してから、自分のブランチ `docs+/<利用者>/…` にコミットして push し、PR 作成の URL を返します。

## 設定

設定は無くても動きます（文書フォルダは `documents/`、無ければ `Documents/` を探します）。変えるときは次の場所に書きます（[DECISIONS.md](documents/DECISIONS.md) 4章）。

| 設定 | 置き場所 |
|---|---|
| 文書フォルダ・公開ブランチ（チームで共通） | リポジトリにコミットする `.docs-plus/config.toml` |
| 利用者名・検索の記録を取らない（人ごと） | `git config docs-plus.user <名前>`／`git config docs-plus.analytics false` |
| その場だけ | `--repo <パス>`／`--docs-dir <フォルダ>` |

```toml
# .docs-plus/config.toml
[docs]
dirs = ["documents"]
public_branch = "main"
```

- 読ませない文書は、文書フォルダ直下の `.docsplusignore` に gitignore と同じ書き方で書きます。
- 消すほどではないが目立たせたくない文書は、frontmatter に `status: archived` を付けます（`--include-archived` のときだけ出ます）。
- ローカルの状態（食い違いの判断など）は `.git/docs-plus/state.sqlite3` に置きます（リポジトリには入りません）。

## 文書の形

```markdown
---
title: 決済 API のエラー仕様
tags: [api, 決済]
summary: エラーコードと返却形式の一覧（1行・80文字まで）
related: [spec/payment-flow.md]
sources: [https://github.com/org/repo/issues/1]
---

本文
```
