---
title: docs+ の Mac 版をリリースする手順
tags: [docs+, 手順書, リリース, macos]
summary: Apple Silicon の Mac 版をビルドして GitHub Release に載せ、試して公開するまでの手順と、止まったときの対処。
related: [SPEC.md]
---

# docs+ の Mac 版をリリースする手順

メンテナーが、Apple Silicon の Mac でビルドした docs+ を GitHub Release で配るための手順です。公開すると、README の 1 行（`mac-install.sh`）で、その版が入るようになります。

コマンドは、どれもリポジトリのルートで実行します。例の `v0.1.0` は、出す版に読み替えてください。

## 用意するもの

- Apple Silicon（M1 以降）の Mac
- [開発者向け資料](https://github.com/liftengineercommunity/docs-plus/blob/main/Developments.md#ビルド) の「ビルド」と「デスクトップアプリ」を動かせる環境（Rust・Node.js・pnpm）
- このリポジトリに書き込める GitHub アカウントでログインした `gh`（`gh auth status` で確かめる）

Apple の開発者登録は要りません。署名は ad-hoc（身元を示さない署名）で、公証は受けません。

## 1. 版を決める

まだ公開していない版を出すなら、この節は飛ばします。公開済みの版の次を出すときは、次の 3 つの版をそろえて上げます。

- `crates/docs-plus/Cargo.toml`
- `apps/desktop/src-tauri/Cargo.toml`
- `apps/desktop/src-tauri/tauri.conf.json`

`cargo check --workspace` を実行すると `Cargo.lock` の版もそろいます。4 つのファイルを PR で main に入れてください（`Cargo.lock` が古いままだと、ビルドが `--locked` で止まります）。

## 2. 最新の main にする

```sh
git switch main && git pull
gh release list
```

同じ版の下書き（Draft）が残っていて、そのあとに main が進んでいるときは、下書きを消します。1 つの版には、同じコミットから作ったものだけを載せるためです。**公開済みの版は消さないでください。**

```sh
gh release delete v0.1.0
```

## 3. ビルドして、下書きに載せる

```sh
make mac-release
```

載せられる状態かを確かめてからビルドし、下書きの Release に次の 3 つを載せます。この時点では、まだ公開されません。

| ファイル | 中身 |
|---|---|
| `docs-plus-app-macos-arm64.tar.gz` | デスクトップアプリ |
| `docs-plus-macos-arm64.tar.gz` | コマンド（CLI と MCP サーバー） |
| `SHA256SUMS-macos-arm64` | 上の 2 つのチェックサム |

`v0.1.0 に macos-arm64 の分を載せました` と出れば成功です。GitHub に載せず、ビルドだけ試すときは `make mac-package` を使います（`target/dist/macos-arm64/` にできる）。

## 4. 公開の前に試す

下書きから取ったファイルを、利用者と同じスクリプトで入れます。この Mac に入っている docs+ は入れ替わります。

```sh
dir=$(mktemp -d)
gh release download v0.1.0 -D "$dir"
DOCS_PLUS_BASE_URL="file://$dir" sh mac-install.sh
~/.local/bin/docs-plus --version
~/.local/bin/docs-plus-app
```

- 表示された版が、出す版と同じ
- アプリが開き、このリポジトリの文書の一覧が出る
- 検索でき、文書を開ける

## 5. 公開する

ここから、誰でもダウンロードできるようになります。

```sh
gh release edit v0.1.0 --draft=false --latest
```

公開すると、版のタグ（`v0.1.0`）ができます。GitHub の Releases の画面から公開しても同じです。プレリリースにはしないでください（`mac-install.sh` は「最新（Latest）」の Release を取るため）。

## 6. 公開したものを確かめる

```sh
curl -fsSL https://raw.githubusercontent.com/liftengineercommunity/docs-plus/main/mac-install.sh | sh
```

## 止まったとき

| 表示 | 対処 |
|---|---|
| `未コミットの変更があります` | `git status` で確かめ、コミットするか退避する |
| `今のコミットがまだ push されていません` | 手順 2 のとおり、最新の main にする |
| `… の版が tauri.conf.json（…）と違います` | 手順 1 のとおり、版をそろえる |
| `v0.1.0 は別のコミット（…）から作られています` | 下書きなら、手順 2 のとおり消してやり直す。公開済みなら、手順 1 で版を上げる |
| `Apple Silicon の Mac で実行してください` | Apple Silicon の Mac で実行する。Rosetta で動くターミナルでも出る |

## 公開したあとに問題が見つかったとき

公開したファイルは差し替えません。直したものを、版を上げて出し直します。
