# docs+ 開発者向け資料

docs+ は、リポジトリの中の文書（`documents/` の Markdown）を、AI と人間が同じ索引で探し、AI が書き、AI が重複・食い違いに気づくための道具です。
正本は GitHub の公開ブランチで、書いたものは PR でレビューされてから正本になります。

- 仕様: [documents/SPEC.md](documents/SPEC.md)／MCP: [documents/MCP_DESIGN.md](documents/MCP_DESIGN.md)／決めること: [documents/OPEN_DECISIONS.md](documents/OPEN_DECISIONS.md)

## インストール

利用者向けのインストールは [README のインストール手順](README.md#インストール) を参照してください。

## ビルド

```sh
make build            # target/debug/docs-plus
make release          # target/release/docs-plus
```

Windowsでは、Rust/Cargoが使える開発環境でルートの `build.bat` を実行すると、上の `make release` と同じCLI版のリリースビルドが行われます。通常の利用者はREADMEのインストール手順を使ってください。

### デスクトップアプリ

Rust、Node.js、pnpm と [Tauri の開発環境](https://v2.tauri.app/start/prerequisites/) を用意し、次を実行します。

```sh
make ui-install
make ui-build
```

## 使い方（人間）

リポジトリの中で実行します（`--repo` で別のリポジトリも指定できます）。

```sh
docs-plus init                         # 導入: 設定ファイルを作り、前提を確かめて手順を案内する。MCP と監査の設定例を表示する
docs-plus status                       # 鮮度・文書数・未解決の食い違い・自分のブランチ・origin の先行
docs-plus search デプロイ 手順          # 空白区切りは AND
docs-plus search 決済 [api]             # [ラベル] はタグでの絞り込み
docs-plus list --newest                # 更新が新しい順の一覧
docs-plus get ops/oncall.md --section 連絡
docs-plus audit                        # 作法・リンク切れ・表記ゆれ。問題があれば終了コード 1
docs-plus sync --dry-run               # ローカルの公開ブランチを origin に ff-only で進められるか（--dry-run を外すと進める）
docs-plus star ops/oncall.md           # 自分用のスターを付ける（unstar で外す・stars で一覧）
```

どのコマンドも `--json` で MCP と同じ形（`as_of` と `result`）を出します。

## 使い方（AI / MCP）

AI クライアントに stdio の MCP サーバーとして登録します。例（Claude Code）:

```sh
claude mcp add docs-plus -- /path/to/docs-plus mcp
```

リポジトリのルートで起動されれば、そのリポジトリの文書を読みます。ツールは `search` / `list` / `get` / `status` / `audit` / `add` / `update` / `delete` / `report_conflict` / `resolve_conflict` / `list_conflicts` / `sync` です（[MCP_DESIGN.md](documents/MCP_DESIGN.md) 2章）。

読み書きの基準は、ローカルの公開ブランチ（`refs/heads/<公開ブランチ>`）です。

- 読むツール（`search` / `list` / `get` / `status`。CLI の同じコマンドも）は、最後の fetch から 5 分たっていれば、読む前に fetch します。読む対象はローカルの公開ブランチのままで、fetch に失敗しても読む処理は止めず、`as_of` の `fetch_status` で伝えます。
- 書き込み（`add` / `update` / `delete`）は、作業ツリーと今いるブランチには触りません。fetch してから、自分のブランチ `docs+/<利用者>/…` にコミットして push し、PR 作成の URL を返します。fetch に失敗しても書き込みは止めず、`as_of` の `fetch_status` で伝えます。
- origin の公開ブランチが先に進んでいると、`status` の `origin_ahead` に出ます。`docs-plus sync`（MCP の `sync`）でローカルの公開ブランチを ff-only で進めます。作業ブランチへの取り込み（merge / rebase）はしません。

## 設定

設定は無くても動きます（文書フォルダは `documents/`、無ければ `Documents/` を探します）。変えるときは次の場所に書きます（[OPEN_DECISIONS.md](documents/OPEN_DECISIONS.md) #5）。

| 設定 | 置き場所 |
|---|---|
| 文書フォルダ・公開ブランチ（チームで共通） | リポジトリにコミットする `.docs-plus/config.toml` |
| 利用者名・検索の記録を取らない（人ごと） | git の管理から外す `.docs-plus/config.local.toml` |
| その場だけ | `--repo <パス>`／`--docs-dir <フォルダ>` |

同じ値が複数あるときは、引数 → `config.local.toml` → `config.toml` → 自動で決めた値、の順に優先します。利用者名が無ければ git の `user.name` を使います。

```toml
# .docs-plus/config.toml
[docs]
dirs = ["documents"]
public_branch = "main"
```

```toml
# .docs-plus/config.local.toml（.gitignore に入れる）
[user]
name = "moto060314"
analytics = false
```

- 読ませない文書は、文書フォルダ直下の `.docsplusignore` に gitignore と同じ書き方で書きます。
- 消すほどではないが目立たせたくない文書は、frontmatter に `status: archived` を付けます（`--include-archived` のときだけ出ます）。
- ローカルの状態は `.git/docs-plus/` に置きます（リポジトリには入りません）。fetch の状態とスターは `state.sqlite3`（スターだけは Git から作り直せないので、消すと失われます）、判断待ちの食い違いは `conflicts/<id>.yml` です。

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

## リリース（メンテナー向け）

Apple Silicon の Mac 版は [Mac 版をリリースする手順](documents/RELEASE-MACOS.md) を参照してください。

ほかの OS の分は、その OS の上でビルドして同じ Release に足します。Apple Silicon の Mac と Windows x64 を対象としています。足すときは次の形にそろえます。

- `scripts/package-<os>.*` を作り、`target/dist/<os>-<arch>/` に配布物と `SHA256SUMS-<os>-<arch>` を置く（例: `windows-x64`。手本は `scripts/package-macos.sh`）
- 配布物の名前は `docs-plus-<os>-<arch>.*`（コマンド）と `docs-plus-app-<os>-<arch>.*`（アプリ）にし、版は入れない
- `scripts/release-draft.sh <os>-<arch>` で載せる。同じ版には、どの OS の分も同じコミットから作ったものだけを載せられる。公開したあとでも、まだ無い OS の分は足せる

### Windows x64 の配布ファイルを作る（メンテナー向け）

Rust/Cargo、Node.js、pnpm、WindowsのTauriビルド環境を用意します。リポジトリのルートで、まずGit Bashから配布対象のコミットを確認します。

```sh
scripts/release-draft.sh check
```

PowerShellで次のコマンドを実行します。

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\package-windows.ps1
```

`target/dist/windows-x64/` にCLI版のZIP、デスクトップ版のZIP、SHA-256のチェックサムが生成されます。Git Bashから既存のリリース用スクリプトで添付します。

```sh
scripts/release-draft.sh windows-x64
```

`windows-install.ps1` はこれらの配布ファイルを取得してインストールする利用者向けスクリプトです。

## ライセンス

[MIT](LICENSE)
