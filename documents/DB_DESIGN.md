---
title: docs+ DB設計（第3正規形）
tags: [docs+, 設計書, db]
summary: ローカルの状態（SQLite）の表と、データの置き場所の一覧を定める。
related: [SPEC.md, NORMALIZATION.md]
---

# docs+ DB設計（第3正規形）

## 対象と保存先

ハッカソン版の `status`、lazy fetch、`add` / `update` / `delete`、`sync` を支えるローカル状態を設計する。受け箱は持たない（fetch で分かった変更は `status` の `origin_ahead` でその場で伝え、記録しない）。自分のブランチの `stage` も、SQLite に持たずに git から毎回出す。そのため SQLite に置くのは、前回の fetch の結果と、①② の後に足すスターだけになる。

| 保存先 | データ | 参照する処理 |
| --- | --- | --- |
| GitHubとローカルGit | Markdown本文、frontmatter、コミット、ブランチ、レビュー、`keep_both` の判断（`.docs-plus/decisions/`） | `get`、`audit`、書き込み時の `base` 比較、マージ判定、`stage` |
| プロセス内メモリ | ローカル公開HEAD時点の索引、タグ、`related` の逆引き、検索用の正規化テキスト | `search`、`list`、`similar`、削除時の関連文書警告 |
| ローカルSQLite | fetchの成否と時刻、スター | `status`、全応答の `as_of`、スターの表示 |
| ローカルのファイル（コミットしない） | 判断待ちの食い違い（`.git/docs-plus/conflicts/<id>.yml`） | `list_conflicts`、`status` の `open_conflicts` |

SQLiteは1クローンにつき1ファイルとし、同じクローンの全MCPプロセスで共有する。保存場所は `git rev-parse --git-common-dir` で求めた共通Gitディレクトリ配下の `docs-plus/state.sqlite3` とする。公開ブランチ名と利用者名（自分のブランチの名前空間）は `.docs-plus/config.toml` と `.docs-plus/config.local.toml` から得る（SPEC 5.1）。文書の識別子は文書フォルダからの相対パスとし、`base` と `if_not_changed_since` にはblob OIDを使う。時刻はUTCのUnixミリ秒で記録する。

書く前の確認の `check_token` は保存しない。「引数＋候補＋その時点のローカル公開ブランチの先頭」のハッシュにし、受け取ったときに作り直して照合する。

## テーブルとキー

実行用DDLは [db_schema.sql](db_schema.sql)（`user_version = 1`）と、その後の migration（[db_migration_2.sql](db_migration_2.sql) …）に記載する。実装は `user_version` が足りないファイルだけを順にそのまま流す。新しいDBも、全部のファイルを順に流して作る。テーブルを足すときは `db_schema.sql` を書き換えず、次の番号の migration を足す（`user_version = 1` の既存DBが上がらなくなるため）。OIDはGitのオブジェクトIDの完全形。Git側でSHA-1またはSHA-256の表記を取得し、同じクローンに異なる形式を混在させない。

| テーブル | 主キー | 保持する情報 |
| --- | --- | --- |
| `fetch_state` | PK `singleton`（値は `1`） | 直近のfetch処理の完了時刻・成否・エラーコードと、最後に成功した時刻・そのときのorigin公開HEAD。行がなければ未実行（`fetch_status: not_yet`） |
| `star` | PK `path` | スターを付けた文書のパスと、付けた時刻 |

`star` は2つ目のmigration（`user_version = 2`、[db_migration_2.sql](db_migration_2.sql)）で足す。SQLiteを消すとスターも消える（SPEC 原則5の例外）。自分のスターだけを持ち、利用者の列は持たない。

```mermaid
erDiagram
    FETCH_STATE {
        integer singleton PK
        text outcome
        integer finished_at_ms
        text error_code
        integer last_success_at_ms
        text last_origin_head_oid
    }
    STAR {
        text path PK
        integer starred_at_ms
    }
```

## 第1正規形から第3正規形まで

どちらのテーブルも、非キー属性は主キーだけで決まり、推移的従属は無い。

| 関係 | 非キー属性を決める関数従属 |
| --- | --- |
| `fetch_state` | `singleton → finished_at_ms, outcome, error_code, last_success_at_ms, last_origin_head_oid` |
| `star` | `path → starred_at_ms` |

`fetch_state` は1行だけのテーブルで、`last_success_at_ms` と `last_origin_head_oid` は「最後に成功したfetch」という同じ事実の2つの面なので、組で `NULL` かどうかをそろえる。

### 文書と索引の論理モデル

仕様上、索引はGitから毎回再構築できる。文書の正規化は次の関係として整理し、SQLiteのDDLには含めない。

| 関係 | キー | 意味 |
| --- | --- | --- |
| `TreeDocument` | `(commit_oid, path)` | そのスナップショットのパスにあるblob。公開・準ブランチをそれぞれ確定したコミットで読む |
| `DocumentContent` | `blob_oid` | そのblobの `title`、`summary`、本文。`updated` はその参照先におけるパスの最終変更コミットから導出する |
| `DocumentTag` | `(blob_oid, normalized_tag)` | 正規化タグ1件。タグの原表記はMarkdownに残る |
| `DocumentRelated` | `(blob_oid, related_path)` | 関連先パス1件。同じコミットの文書集合から逆引きを作る。存在しないパスも監査で検出できるように保持する |
| `DocumentSource` | `(blob_oid, position)` | `sources` のURL1件。順序はfrontmatterの並びで、`get` で返す |

`related` と `sources` は独立した繰り返しなので同じ明細にまとめない。`sources` は検索索引に入れず、URLへの到達確認も行わない。未知のfrontmatterキーや配列の原表現が必要な書き戻しでは、Gitの元のMarkdownを読む。壊れたfrontmatterは文書ごとに警告し、索引の構築は続行する。

## 更新と判定の流れ

### Fetch

1. lazy fetch（最後のfetchから5分。書く前は必ず）で `git fetch --prune` を行う。
2. 成功したら `fetch_state` に完了時刻と、そのときのorigin公開HEADを記録する。失敗したら前回の成功時刻とorigin公開HEADを残して、最新の失敗を記録する。通信の失敗からブランチの削除を推定しない。
3. 変更の概要は記録しない。`status` は呼ばれたときに、ローカル公開ブランチとorigin公開ブランチの差（`origin_ahead`: originにあってローカルに無いコミットの数、そのうち文書フォルダを変えたコミットの数、ローカルにあってoriginに無いコミットの数）をgitから出す。

### 内容一致と `stage`

- 自分のブランチの `stage` は、gitから毎回出す。判定はSPEC 5.4の表のとおり。
- マージの根拠はblobの比較とする。ブランチで変えた文書の各パスを、比較先（`origin/<公開ブランチ>` またはローカル公開ブランチ）のツリーで引き直し、すべて一致したら「入っている」とする。削除の比較では両側の不在を同値とする。squash・rebaseでは公開コミットの履歴にブランチのコミットが残らないため、履歴では判定しない。
- 失うのは、「マージされないままリモートのブランチが消えた」ときの区別だけ（`local_only` に見える）。実害は小さいので許容する。
- 同じ判定を、書く前の確認の候補（他のメンバーの未マージのブランチ）にも使う。

`committed` は操作で作ったGitコミットに基づき、`pushed` は確認済みの結果を示す。`pr_url` はGitHubの比較・作成URLとして組み立てる。Phase 1のアプリ内ではPRのIDや状態を取得せず、`gh` に依存しない。

### 排他と失敗からの復旧

- 初期化時にWALを有効にし、接続ごとに `PRAGMA foreign_keys = ON` とタイムアウト（10秒）を設定する。読み取り系がlazy fetchのロックを取得できないときは、前回確定した結果で応答する。変更系と `sync` はタイムアウト付きで待ち、ロックを取得できた処理だけがGitを更新する。
- 書き込みはローカル公開ブランチを基準にするので、変更直前のfetchに失敗しても止めない。失敗は `as_of` の `fetch_status` で伝える。`base` は、自分のブランチで変えた文書ならその先頭、それ以外はローカル公開ブランチと比較する。書き込みは作業ツリーを使わず、配管コマンドで自分のブランチにコミットを作る。
- GitとSQLiteを同じトランザクションで確定する必要は無い。SQLiteに残すのはfetchの結果だけで、`stage` はgitから毎回出すためである。
- `sync` はローカル公開ブランチをff-onlyで進めるだけで、作業ブランチには取り込まない。`dry_run` はローカル公開ブランチや作業ファイルを変えない。取り込み後の読み取りは実際の公開HEADとメモリ索引の対象コミットを比較し、ずれていたら再構築する。
- `as_of.fetched_at` は直近のfetch処理の完了時刻、`fetch_status` は `ok`・`failed`・`not_yet`（未実行）を示す。`as_of.commit` は読み取りに使ったローカル公開コミットを返し、明示的な `get(ref)` では解決した参照先を返す。SQLiteを失った場合も、失われるのはfetchの記録とスターだけで、ほかはGitの現状から出し直せる。

## 提案資料との対応

| 資料 | 設計への反映 |
| --- | --- |
| `SPEC.md` §5.1〜5.3、§5.8 | Gitの文書識別、メモリ索引、タグと `related`、blobベースのAPIを文書モデルへ反映 |
| `SPEC.md` §5.4〜5.5、§5.7、§7 | SQLite WAL、内容一致、ff-only、fetch失敗と `stage` を実行用DDL・処理手順に反映。受け箱は持たない（OPEN_DECISIONS #21） |
| `USE-CASE-DIAGRAM.md` §3〜6と `USE-CASE-SYSTEM-FLOW-DIAGRAM.md` | 作成・レビュー・公開・各クローンでの取り込みを分け、監査には文書の永続化を追加しない |
| `SPEC_DIFF.md` A-2〜A-7 | 起動時fetchはlazy fetchと同じ処理を呼ぶ。通知はPhase 1では持たない（その場で伝える表示で代える）。タイムラインの作成日時はGitから取得する |
| `SEARCH_ANALYTICS.md` §2〜5 | 記録はSQLiteではなく、ローカルのorphanブランチ `docs-plus-analytics` に貯めて main の `.docs-plus/analytics/<利用者名>.json` に入れる（OPEN_DECISIONS #21）。SQLiteのDDLには含めない |

参照した資料は `feat/documents-import-from-demo` のコミット `24900e9`。別ブランチの短いユースケース図も確認し、公開と取り込みの区別を照合した。[資料一式](https://github.com/liftengineercommunity/docs-plus/tree/24900e931831fc5d4aaec9cc342a7b27d6486b1780a9a8c490695983836debda/documents) · [別ブランチのユースケース図](https://github.com/liftengineercommunity/docs-plus/blob/9b1389fc776debe096434d8e2cd5153124167e518695b1a9fcb73fb8c817e22b/docx/use-case-diagram.md)
