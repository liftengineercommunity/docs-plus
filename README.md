# docs+（ドックスプラス）

開発元 LIFT

**チームの仕様書や手順書を、必要なときにすぐ探せる。**

docs+ は、GitHub のリポジトリにある Markdown 文書を、人と AI が一緒に検索・閲覧・管理するツールです。

## インストール

Git が使える環境で、OS に合ったコマンドを実行してください。CLI版とデスクトップアプリが入ります。

### Windows（x64）

Windows版が [GitHub Releases](https://github.com/liftengineercommunity/docs-plus/releases) に公開された後、PowerShell を開き、次の1行を実行します。

Windows 10 などで WebView2 が未導入の場合は、[Microsoft の WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/#download-section) が必要です。

```powershell
$installer = Join-Path $env:TEMP 'docs-plus-install.ps1'; curl.exe -fsSL https://raw.githubusercontent.com/liftengineercommunity/docs-plus/main/windows-install.ps1 -o $installer; if ($LASTEXITCODE -eq 0) { powershell.exe -NoProfile -ExecutionPolicy Bypass -File $installer }
```

インストールが完了したら、PowerShell を開き直してください。更新するときは、アプリを閉じて同じコマンドを実行します。

### Mac（Apple Silicon）

ターミナルを開き、次のコマンドを実行します。

```sh
curl -fsSL https://raw.githubusercontent.com/liftengineercommunity/docs-plus/main/mac-install.sh | sh
```

インストール時の案内に従ってください。更新するときも同じコマンドを実行します。Appleの公証を受けていないため、ブラウザから直接取得した場合はmacOSの警告が出ます。

ビルド済みのファイルは [GitHub Releases](https://github.com/liftengineercommunity/docs-plus/releases) から取得できます。各OSの配布ファイルが公開されてから利用できます。

## 文書を読む

初めて自分のリポジトリで使うときは [導入から使い始めるまでの手順](documents/GETTING-STARTED.md) を参照してください。

文書のあるGitリポジトリのフォルダで、次のコマンドを実行します。

```sh
docs-plus-app
```

別のリポジトリを開きたいときは `docs-plus-app "フォルダのパス"` と指定します。

1. 画面上部に検索語を入力して検索します。
2. 左側の結果を選ぶと、右側に本文が表示されます。
3. 必要に応じてタグ・フォルダで絞り込んだり、スターを付けてよく読む文書を見つけやすくできます。

チームで初めて docs+ を導入する場合は、対象のリポジトリで `docs-plus init` を実行して案内に従ってください。

## AI と一緒に使う

MCP 対応の AI クライアントでも同じ文書を検索・閲覧できます。登録方法は `docs-plus init` の案内と [開発者向け資料](Developments.md) を参照してください。

## 検索・閲覧の記録

チームで検索結果を改善するため、検索語や閲覧した文書などの行動を記録し、チームのリポジトリに共有します。記録の停止方法は [検索の記録について](documents/SEARCH_ANALYTICS.md) を参照してください。

## 困ったとき

- 起動できない場合は、対象フォルダが Git リポジトリか確認してください。
- 文書が見つからない場合は、検索条件や文書フォルダ（`documents/` または `Documents/`）を確認してください。
- 問題が続く場合は [GitHub Issues](https://github.com/liftengineercommunity/docs-plus/issues) から相談できます。

## 詳細資料

- [開発者向け資料・ソースからのビルド](Developments.md)
- [仕様書・設計資料](documents/README.md)
- [ライセンス（MIT）](LICENSE)
