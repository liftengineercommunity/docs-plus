# docs+（ドックスプラス）

開発元 LIFT

**チームの仕様書や手順書を、必要なときにすぐ探せる。**

docs+ は、GitHub のリポジトリに置いた Markdown 文書を、人と AI が一緒に探し、読み、管理するためのツールです。

たとえば「API のエラー仕様はどこ？」「デプロイ手順を教えて」「この仕様は今も正しい？」という疑問を、チームの文書から調べられます。

## できること

- **探す** — キーワードやタグで文書を検索する。
- **読む** — デスクトップアプリで本文や関連する文書を確認する。
- **覚えておく** — よく使う文書にスターを付ける。
- **確かめる** — 文書のリンク切れ、内容の食い違い、更新の必要な箇所を見つける。
- **更新する** — AI に文書の変更を頼み、GitHub の Pull Request（PR）でチームの確認を受ける。

## 導入方法

### Windows（x64）

Gitが使えるPCで、PowerShellを開き、次のコマンドを実行します。

```powershell
curl.exe -fsSL https://raw.githubusercontent.com/liftengineercommunity/docs-plus/main/windows-install.ps1 -o "$env:TEMP\docs-plus-install.ps1"
if ($LASTEXITCODE -eq 0) { powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$env:TEMP\docs-plus-install.ps1" }
```

GitHub Releases の最新版から、CLI版とデスクトップアプリを取得し、SHA-256で確認したうえでインストールします。Rustやpnpmによるビルドは不要です。

- インストール先は `%LOCALAPPDATA%\Programs\docs-plus` です。
- Windows版の配布状況は [GitHub Releases](https://github.com/liftengineercommunity/docs-plus/releases) で確認できます。Windows版の実行ファイルが公開されてから利用できます。
- 更新するときは、docs+を閉じて同じ手順を実行します。
- 削除するときは、上記のインストール先のフォルダを削除します。

続けて、同じPowerShellで次を実行します。PowerShellを開き直したときも実行してください。

```powershell
$env:Path = "$env:LOCALAPPDATA\Programs\docs-plus;$env:Path"
docs-plus --version
```

### Mac（Apple Silicon）

```sh
curl -fsSL https://raw.githubusercontent.com/liftengineercommunity/docs-plus/main/mac-install.sh | sh
```

アプリとCLI版が入ります。もう一度実行すると最新の版に入れ替わります。

```sh
docs-plus-app         # 今いるリポジトリをアプリで開く（パスを指定することもできます）
```

- FinderやLaunchpadから開く場合は、どのリポジトリか分からないため読み込めません。
- Mac版はAppleの公証を受けていません。ブラウザから配布ファイルを取得すると、起動時にmacOSが警告を出します。
- 削除するときは、インストールの最後に表示されるコマンドを使います。

## 最初の使い方（Windows）

### 1. 読みたいリポジトリを用意する

チームのGitHubリポジトリをPCに取得します。すでに取得している場合は、そのフォルダを使用してください。

docs+ 自体の設計書で試したい場合は、PowerShell で以下を実行します。

```sh
git clone https://github.com/liftengineercommunity/docs-plus.git
```

docs+ は通常、対象リポジトリの `documents/`（または `Documents/`）内の文書を読みます。

### 2. チームで初めて使う場合の設定

チームのリポジトリに初めて docs+ を導入する場合は、コマンド版で `init` を実行します。すでに導入済みのリポジトリを読む場合は、手順3へ進んでください。

PowerShell で以下を実行します。

```powershell
docs-plus --repo "C:\work\team-project" init
docs-plus --repo "C:\work\team-project" status
```

`C:\work\team-project` は、読みたいリポジトリがPCにある実際のフォルダに置き換えてください。`init` の案内に沿って共有設定を用意し、Markdown 文書を公開ブランチに反映します。

### 3. デスクトップアプリを起動する

PowerShellで次のコマンドを実行します。

```powershell
docs-plus-desktop --repo "C:\work\team-project"
```

画面に文書一覧が表示されれば導入完了です。

## 使い方

### 文書を検索する

1. 画面上部の検索欄にキーワードを入力します。
2. **検索**を押します。Enter キーでも検索できます。
3. 左に表示された一覧から文書を選びます。右側で本文を読めます。
4. 必要に応じてタグやフォルダで絞り込んだり、文書の `☆` を押してスターを付けたりします。

| 入力例 | 探すもの |
| --- | --- |
| `デプロイ` | デプロイに関する文書 |
| `デプロイ 手順` | 両方の言葉に一致する文書 |
| `決済 [api]` | 決済に関する `api` タグの文書 |

検索欄を空に戻すと文書一覧を表示できます。docs+ 自体で試すときは、`仕様` や `検索` を入力してみてください。

## 画面上のボタンの意味

画面上部の「メニュー」または直接表示されているボタンから、次の項目を選べます。

| ボタン | 使う場面 |
| --- | --- |
| 要判断 | AI が文書を書こうとしたときに見つけた、内容の食い違いを確認したい。 |
| 確認が要る文書 | 関連する文書が変わり、古くなっていないか確かめたい。 |
| ☆ スター | 自分がよく読む文書を開きたい。 |
| 自分のブランチ | 自分の変更がレビュー待ちか、マージ済みかを知りたい。 |
| 監査 | 文書の書式、リンク切れ、タグの表記ゆれなどを点検したい。 |
| 取り込み | GitHub にあり、手元にはまだない変更を確認したい。 |

本文の関連文書や出典も、文書の下部からたどれます。

## 最新の文書を読むには

docs+ は、リポジトリの公開ブランチ（通常は `main`）の手元にある版を読みます。画面の `origin 確認済み` は、GitHub 側の状態を確認できたことを意味します。

「取り込み」に件数が出ていたら、GitHub 側に新しい変更があります。取り込む前に内容を確認し、必要に応じてチームの了承を得てください。

デスクトップアプリでは取り込み待ちの内容を確認できます。実際の取り込みは、AI クライアントの sync 操作または次のコマンドで行います。

```sh
docs-plus sync --dry-run  # 取り込めるかを確認する
docs-plus sync           # 確認後に取り込む
```

## AI と一緒に使う（任意）

MCP 対応の AI クライアントに docs+ を登録すると、AI も同じ文書を検索できます。登録方法は、対象リポジトリで `docs-plus init` を実行したときの案内に従ってください。

登録後は、たとえば次のように依頼できます。

> docs+ でデプロイ手順を探して、読むべき文書名と要点を教えて。

> 決済APIの仕様を確認して、古くなった記述があれば変更案を出して。

AI が文書を変更するときは、専用のブランチに変更を作成し、GitHub で PR を開くためのURLを返します。チームが内容をレビューし、マージした変更が公開版になります。

## ターミナルから使いたい方へ

デスクトップアプリと同じ文書を、コマンドでも検索できます。読みたいリポジトリの中で実行してください。

```sh
docs-plus status                   # 文書の状態を確認
docs-plus search "デプロイ 手順"    # 文書を検索
docs-plus list --newest            # 新しい文書から一覧表示
docs-plus get README.md            # 文書フォルダ内の README.md を読む
docs-plus audit                    # 文書を点検
```

詳しい設定やコマンド例は [Developments.md](Developments.md) を参照してください。

## 検索・閲覧の記録について

チームで検索結果を改善するため、検索語や開かれた文書などの行動が記録され、チームのリポジトリに共有されます。

記録を希望しない場合は、リポジトリの `.docs-plus/config.local.toml` の `[user]` に次の設定を追加してください。

```toml
[user]
analytics = false
```

すでに `[user]` の欄がある場合は `analytics = false` の行だけ追加してください。この設定は個人用です。詳しくは [検索の記録について](documents/SEARCH_ANALYTICS.md) を参照してください。

## 困ったとき

| 状況 | まず確認すること |
| --- | --- |
| 起動できない | 指定したフォルダが Git リポジトリか、Git が利用可能か。 |
| 文書が見つからない | 文書フォルダと公開ブランチが正しいか、文書が公開ブランチにコミットされているか。検索語や絞り込みを減らしてみる。 |
| GitHub から取得できない | ネット接続、GitHub のアクセス権、`origin` の設定。 |
| 手元の内容が古い | 「取り込み」の件数を確認し、必要な変更を取り込む。 |

問題が続く場合は、[GitHub Issues](https://github.com/liftengineercommunity/docs-plus/issues) で相談してください。エラー表示と、何をしようとしたかが分かると対応しやすくなります。

## ソースからビルドする方へ（開発者向け）

CLI版の開発用コマンドは [Developments.md](Developments.md) の「ビルド」に記載されています。

| 目的 | Makefileのコマンド | 同等のCargoコマンド |
| --- | --- | --- |
| デバッグビルド | `make build` | `cargo build` |
| リリースビルド | `make release` | `cargo build --release` |

Windowsでは、Rust/Cargo が使える開発環境で `docs-plus` リポジトリのルートから `build.bat` を実行することで、`make release` と同じCLI版のビルドが行われます。

```powershell
.\build.bat
```

実行ファイルは `target/release/docs-plus.exe` に生成されます。終了時のキー入力を省略する場合は `.\build.bat --no-pause` を実行します。

CLI版とデスクトップ版の配布ファイルを作成する方法は [Developments.mdのリリース手順](Developments.md#リリースメンテナー向け) にあります。

## 詳細資料

- [開発者向けの設定・CLI・MCP・文書の作法](Developments.md)
- [仕様書](documents/SPEC.md)
- [ライセンス（MIT）](LICENSE)
- [設計書と関連資料の一覧](documents/README.md)
