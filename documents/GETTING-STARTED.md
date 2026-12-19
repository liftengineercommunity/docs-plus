---
title: docs+ を自分のリポジトリで使い始める手順
tags: [docs+, 手順書, 導入]
summary: docs+ を入れて、使いたいリポジトリで準備し、アプリ・コマンド・Claude Code から使うまでの手順。
related: [SPEC.md, SEARCH_ANALYTICS.md]
---

# docs+ を自分のリポジトリで使い始める手順

docs+ は、今いるフォルダの git リポジトリを対象にします。使いたいリポジトリごとに、手順 2〜4 を 1 回ずつ行います。チームの誰かが済ませていれば、ほかの人は手順 1 のあと、最新の main を取り込んで手順 5 に進めます。

## 1. docs+ を入れる（1 台につき 1 回）

[README のインストール手順](https://github.com/liftengineercommunity/docs-plus/blob/main/README.md#インストール) に従って、使っている OS の docs+ を入れます。

```sh
docs-plus --version
```

Windows でコマンドが見つからない場合は PowerShell を開き直してください。Mac ではインストールの最後に表示される PATH 設定の案内に従ってください。

## 2. 使いたいリポジトリで準備する

```sh
cd ~/path/to/使いたいリポジトリ
git switch main && git pull
docs-plus init
```

設定ファイル（`.docs-plus/config.toml`）を作り、`.gitignore` に 1 行足します。`前提は済んでいます` と出れば準備できています。`[済]` でない項目があれば、表示される案内に従ってください。最後に出る YAML は、PR で文書を自動で監査したいときだけ使います。

文書フォルダが `documents/` でなければ、`.docs-plus/config.toml` の `dirs` の行の `#` を外して書き換えます。

```toml
dirs = ["docs"]
```

### 検索の記録について（コミットする前に確かめる）

docs+ は、検索や閲覧の記録を、PR を通さずに公開ブランチ（main）へ直接 push します。変えるのは `.docs-plus/analytics/` の中だけです。

- main への push を PR 必須にしているときは、`.docs-plus/analytics/` への push を許す設定が要ります。
- 記録を止めたい人は、それぞれ `.docs-plus/config.local.toml` を作って次のように書きます（コミットされない、自分だけの設定です）。

```toml
[user]
analytics = false
```

## 3. 文書を用意する

すでに文書があれば飛ばします。例: `documents/ops/deploy.md`

```markdown
---
title: デプロイの手順
tags: [ops]
summary: 本番に出すときの手順。
---

# デプロイの手順

1. main を最新にする
```

## 4. main に入れる

docs+ が読むのは、公開ブランチ（main）にコミットされた文書だけです。書いただけの文書や、作業ブランチにしか無い文書は出ません。文書フォルダが違うときは、`documents` を読み替えてください。

```sh
git switch -c docs/setup-docs-plus
git add .docs-plus/config.toml .gitignore documents
git commit -m "docs: docs+ を導入する"
git push -u origin docs/setup-docs-plus
gh pr create --fill
```

PR をマージしたら、手元も最新にして確かめます。`文書: 1 件` のように、1 件以上になっていれば準備完了です。

```sh
git switch main && git pull
docs-plus status
```

## 5. 使う

| したいこと | コマンド |
|---|---|
| アプリで開く | `docs-plus-app` |
| 探す | `docs-plus search デプロイ` |
| 読む | `docs-plus get ops/deploy.md` |
| リンク切れなどを調べる | `docs-plus audit` |
| ほかの人の変更を、手元の main に取り込む | `docs-plus sync` |

移動せずに、リポジトリを指定することもできます。

```sh
docs-plus-app ~/path/to/リポジトリ
docs-plus --repo ~/path/to/リポジトリ status
```

## 6. Claude Code から使う

使いたいリポジトリの中で、1 回登録します。登録は、そのリポジトリでだけ効きます。

Mac:

```sh
claude mcp add docs-plus -- ~/.local/bin/docs-plus mcp
claude mcp list
```

Windows（PowerShell）:

```powershell
claude mcp add docs-plus -- "$env:LOCALAPPDATA\Programs\docs-plus\docs-plus.exe" mcp
claude mcp list
```

一覧に `docs-plus` が出たら、Claude Code を開き直します。「docs-plus でデプロイの手順を探して」のように頼めます。

AI が書いた文書は、main ではなく別のブランチに push され、PR を作る URL が返ります。人が確かめてマージしてください。

## 困ったとき

| 症状 | 対処 |
|---|---|
| 文書が 0 件 | 文書が main に入っているか、`.docs-plus/config.toml` の `dirs` が正しいかを見る |
| アプリで読み込めない | Finder からではなく、リポジトリの中で `docs-plus-app` を実行する |
| ほかの人の文書が出ない | `docs-plus sync` を実行する |
