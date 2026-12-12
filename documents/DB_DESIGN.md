# docs+ DB設計（第3正規形）

## 対象と保存先

ハッカソン版の `status`、`list_changes`、lazy fetch、`add` / `update` / `delete`、`sync` を支えるローカル状態を設計する。SQLiteには、前回の通信結果、受け箱の変更概要と既読・無視、自分の変更のpush確認を保存する。公開ブランチへの反映とローカルへの取り込みは、それぞれ別に判定する。

| 保存先 | データ | 参照する処理 |
| --- | --- | --- |
| GitHubとローカルGit | Markdown本文、frontmatter、コミット、ブランチ、レビュー | `get`、`audit`、書き込み時の `base` 比較、マージ判定 |
| プロセス内メモリ | 公開HEAD時点の索引、タグ、`related` の逆引き、検索用の正規化テキスト | `search`、`list`、`similar`、削除時の関連文書警告 |
| ローカルSQLite | fetchの成否、ブランチ先頭ごとの受け箱、固定した差分、push確認 | `status`、`list_changes`、再起動後の再試行 |

SQLiteは1クローンにつき1ファイルとし、同じクローンの全MCPプロセスとworktreeで共有する。保存場所は `git rev-parse --git-common-dir` で求めた共通Gitディレクトリ配下の `docs-plus/state.sqlite3` とする。`origin`、公開ブランチ名と自分のブランチ名前空間はクローン設定から得る。文書の識別子は正規化したリポジトリ相対パスとし、`base` と `if_not_changed_since` にはblob OIDを使う。時刻はUTCのUnixミリ秒で記録する。

## テーブルとキー

実行用DDLは [db_schema.sql](db_schema.sql) に記載する（`user_version = 1`）。`conflict` と `write_check` は実装の2つ目のmigration（`crates/docs-plus/src/state.rs`、`user_version = 2`）で作る。OIDはGitのオブジェクトIDの完全形。Git側でSHA-1またはSHA-256の表記を取得し、同じクローンに異なる形式を混在させない。

| テーブル | 主キーと外部キー | 保持する情報 |
| --- | --- | --- |
| `fetch_state` | PK `singleton`（値は `1`） | 直近のfetch処理の完了時刻・成否・エラーコードと、最後に成功した時刻・そのときのorigin公開HEAD。行がなければ未実行 |
| `change_set` | PK `(base_key, head_oid)` | 固定した比較元と先頭、比較範囲のコミット数、変更した文書の内容がすべて一致したことを最初に確認したorigin公開コミット |
| `change_file` | PK `(base_key, head_oid, path)`、FK `(base_key, head_oid)` → `change_set` | パスごとの前後のオブジェクトID・Gitモード・増減行数。バイナリなど行数が取れない場合は両方 `NULL` |
| `inbox_entry` | PK `(branch_ref, head_oid)`、FK `(base_key, head_oid)` → `change_set` | ブランチ先頭ごとの初回検知時刻、既読・無視、他の先頭に更新されたか、リモートから消えたか |
| `owned_revision` | PK `(branch_ref, head_oid)`、FK `(base_key, head_oid)` → `change_set` | 自分の作業ブランチのコミットごとの比較元と、該当コミットをpushできたと確認した時刻。オフラインの新規作成も記録できる |
| `conflict` | PK `id` | 文書どうしの食い違い。2つのパス、判断したときのそれぞれのblob、説明、判断（`align_old`・`keep_both`・`drop_new`・`defer`。未判断は `NULL`）、メモ、報告・判断の時刻。`defer` は未解決として残す（[MCP_DESIGN.md](MCP_DESIGN.md) 5章） |
| `write_check` | PK `token` | 書く前の確認の `check_token`。操作、書こうとした内容の指紋、確認を求めた候補のパス、`align_old` のときの `group`、発行時刻（1時間で無効。MCP_DESIGN 4章） |

```mermaid
erDiagram
    CHANGE_SET ||--o{ CHANGE_FILE : contains
    CHANGE_SET ||--o{ INBOX_ENTRY : summarized_by
    CHANGE_SET ||--o{ OWNED_REVISION : tracked_by

    CHANGE_SET {
        text base_key PK
        text head_oid PK
        integer commit_count
        text matching_origin_oid
    }
    CHANGE_FILE {
        text base_key PK, FK
        text head_oid PK, FK
        text path PK
    }
    INBOX_ENTRY {
        text branch_ref PK
        text head_oid PK, FK
        text base_key FK
        text review_state
    }
    OWNED_REVISION {
        text branch_ref PK
        text head_oid PK, FK
        text base_key FK
        integer push_confirmed_at_ms
    }
    FETCH_STATE {
        integer singleton PK
        text outcome
        integer finished_at_ms
        text last_origin_head_oid
    }
```

`branch_ref` はGitの `refs/heads/…` にそろえる。originのリモート追跡refと照合するときは対応する名前に変換する。部分一意インデックスで、ブランチごとに現行の受け箱項目を1件に制限する。過去の先頭も同じ主キーで保持する。`change_set` の差分行は外部キーで結合し、`inbox_summary` から件数・判明分の行数合計・行数不明のファイル数を得る。フォルダと変更種別は `path` や前後のオブジェクトから導出する。

## 第1正規形から第3正規形まで

正規化前の受け箱を、ブランチと先頭に対して変更ファイルの一覧をぶら下げたレコードと考える。たとえば `group` の変更では同じ先頭に仕様書の更新と古い手順書の削除が入る。

| 段階 | 分解 | 依存関係と効果 |
| --- | --- | --- |
| 第1正規形 | `変更明細(branch_ref, head_oid, path, base_key, 初回検知, 既読状態, コミット数, 前後のOID・モード, 増減行数)` | 変更ファイルを1パス1行にする。リストやJSONとして格納せず、追加・更新・削除を同じ粒度で扱う |
| 第2正規形 | ブランチ先頭の情報と、差分に含まれるファイルの情報を分離する | `(branch_ref, head_oid)` だけで比較元・初回検知・既読状態が決まる。ファイルの情報は `(base_key, head_oid, path)` の全体で決まる。既読の更新を1行で行える |
| 第3正規形 | 比較範囲の情報を `change_set` に独立させ、`inbox_entry` と `owned_revision` から参照する | 受け箱にコミット数を残すと `(branch_ref, head_oid) → (base_key, head_oid) → commit_count` の推移的従属がある。コミット数と内容一致の確認は `(base_key, head_oid)` で一元化し、同じ差分を持つ複数ブランチで共有する |

| 関係 | 非キー属性を決める関数従属 |
| --- | --- |
| `fetch_state` | `singleton → finished_at_ms, outcome, error_code, last_success_at_ms, last_origin_head_oid` |
| `change_set` | `(base_key, head_oid) → commit_count, matching_origin_oid` |
| `change_file` | `(base_key, head_oid, path) → old_oid, new_oid, old_mode, new_mode, added_lines, deleted_lines` |
| `inbox_entry` | `(branch_ref, head_oid) → base_key, first_seen_at_ms, review_state, retired_at_ms, retired_reason` |
| `owned_revision` | `(branch_ref, head_oid) → base_key, push_confirmed_at_ms` |

たとえば同じ先頭が2本のブランチから参照されても、Aを既読にした事実はAの `inbox_entry` にだけ保存する。差分の件数は比較範囲につき1つ。行数合計、`merged`、`synced`、`published_clean` は読み出し時の判定に使うため、更新対象の列として重複させない。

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

### Fetchと受け箱

1. `git fetch --prune` 後に、公開ブランチと準ブランチの先頭OIDを確定する。準ブランチの比較元は初回観測時の公開コミットとの `merge-base`。共通履歴のない枝は `base_key = 'empty'` とし、空ツリーとの差分と先頭から到達するコミット数を使う。公開ブランチ自身の取り込み待ちは、その時点のローカル公開HEADとの差分で扱う。分岐時の変更概要は共通祖先から作り、取り込み可否は別途ff-onlyで判定する。
2. 比較元と先頭を固定し、`git rev-list --count` と `git diff --no-renames` から変更概要を作る。差分はNUL区切りで取得する。リネームは削除と追加の2行になる。パスで結合できない、または正確に読み取れない差分はエラーとして扱い、部分的な結果でマージを確定しない。
3. 同じ `(branch_ref, head_oid)` を再び検知した場合は比較元・初回検知・既読状態を維持する。先頭が変わった場合は前の項目を `superseded` にしてから、新しい先頭を登録する。先頭が戻った場合は既存の項目を再有効化する。`--prune` で消えた項目は `pruned` で終了し、マージを確認できたかどうかは別に残す。
4. 成功時は受け箱の更新と `fetch_state` の成功情報を同じSQLiteトランザクションで確定する。通信または差分構築に失敗した場合は、前回の成功時刻・公開HEADと受け箱を残して、最新の失敗を記録する。通信の失敗からブランチの削除を推定しない。

`list_changes` は現行項目の変更概要と、自分の作業ブランチの `stage` を返す。終了済みの項目は既定の一覧、`similar`、`include_drafts` の候補から外す。`ignored` は受け箱の表示設定として扱い、その準ブランチの未マージ状態は内容で判定する。公開ブランチの先行はローカル公開HEADと最後に観測したorigin公開HEADから判断する。公開ブランチの項目は、その差分がローカルに取り込まれた時点で取り込み待ち一覧から外す。

### 内容一致と `stage`

- `changed_document` の各パスを、確認時点のorigin公開ツリーで引き直す。準ブランチの新blobとすべて一致したときだけ `matching_origin_oid` を保存する。削除の比較では両側の不在を同値とする。SQLiteで照合する場合は `IS` / `IS NOT` を使う。文書の変更が0件の差分は内容一致だけで判定しない。非Markdownファイルの増減は概要に含める。
- squash・rebaseでは公開コミットの履歴に準ブランチのコミットが残らない場合がある。マージの根拠はblobの比較とし、一度確認したorigin公開コミットは証拠として残す。公開履歴が書き換わり、その証拠コミットが新しいorigin公開HEADの祖先から外れた場合は、最新のツリーを再検証して証拠を更新する。一致しなければ `matching_origin_oid` を空に戻す。ブランチの削除だけを観測した場合は、一覧から終了扱いにしてもマージ済みと表示しない。
- 自分のブランチはGitのローカルrefから現在の先頭を取得する。`owned_revision` は該当先頭の行を参照し、古い先頭のpush成功を、新しい先頭に引き継がない。

| `stage` | 判定 |
| --- | --- |
| `local_only` | ローカルにコミットがあり、現在の先頭のpush成功をまだ確認していない |
| `pushed` | 同じ先頭のpush成功を確認したか、対象のoriginブランチに同じコミットが含まれることを観測した。公開側での内容一致は未確認 |
| `merged_on_origin` | pushを確認でき、origin公開ブランチで内容一致を確認した。ローカルへの取り込みは未確認 |
| `synced` | `merged_on_origin` の根拠があり、ローカル公開ブランチに一致を確認したコミットが入ったか、対象文書の内容がすべて一致した |

`committed` は操作で作ったGitコミットに基づき、`pushed` は確認済みの結果を示す。`pr_url` はGitHubの比較・作成URLとして組み立てる。Phase 1のアプリ内ではPRのIDや状態を取得せず、`gh` に依存しない。ブランチが消えてマージの証拠が得られなかった場合や、処理が中断されてpush結果が分からない場合は、その不明点を結果と一緒に返す。

### 排他と失敗からの復旧

- 初期化時にWALを有効にし、接続ごとに `PRAGMA foreign_keys = ON` とタイムアウトを設定する。書き込みには `BEGIN IMMEDIATE` を用いる。読み取り系がlazy fetchの書き込みロックを取得できないときは、前回確定した結果で応答する。変更系と `sync` はタイムアウト付きで待ち、ロックを取得できた処理だけがGitを更新する。
- `update` / `delete` は変更直前のfetchに失敗したら止める。公開済み文書の `base` はfetch直後のorigin公開ツリー、下書きだけにある文書はその準ブランチの先頭と比較する。`add` のオフライン時はローカルにコミットまで行い、再実行時は同じ変更のコミットを増やさず、未確認のpushを進める。更新や削除の操作先は自分の作業ブランチのworktreeとする。
- GitとSQLiteを同じトランザクションでは確定できない。コミット後にSQLiteが確定する前に停止した場合は、次回に自分の名前空間のGit refから該当先頭を発見し、差分を再構築する。push後の停止は次回のfetchで同じ先頭または到達可能性を照合する。リモートrefが既に消えて確認できない場合は、再送やマージ済みを自動で決めず、確認できた事実と不明点を返す。
- `sync` は未コミット変更と分岐を確認し、承認後に確定したorigin公開コミットへff-onlyで取り込む。`dry_run` はローカル公開ブランチや作業ファイルを変えない。取り込み後の読み取りは実際の公開HEADとメモリ索引の対象コミットを比較し、ずれていたら再構築する。
- `as_of.fetched_at` は直近のfetch処理の完了時刻、`fetch_status` は `ok`・`failed`・未実行を示す。`as_of.commit` は読み取りに使った公開コミットを返し、明示的な `get(ref)` では解決した参照先を返す。準ブランチの検索ヒットにはブランチを添える。SQLiteを失った場合はGitの現状から再構築する。過去の既読・無視や、現在のGitから証明できない確認履歴は失われる。

## 提案資料との対応

| 資料 | 設計への反映 |
| --- | --- |
| `SPEC.md` §5.1〜5.3、§5.8 | Gitの文書識別、メモリ索引、タグと `related`、blobベースのAPIを文書モデルへ反映 |
| `SPEC.md` §5.4〜5.5、§5.7、§7 | SQLite WAL、ブランチと先頭の受け箱、内容一致、ff-only、fetch失敗と `stage` を実行用DDL・処理手順に反映 |
| `USE-CASE-DIAGRAM.md` §3〜6と `USE-CASE-SYSTEM-FLOW-DIAGRAM.md` | 作成・レビュー・公開・各クローンでの取り込みを分け、監査と既読操作には文書の永続化を追加しない |
| `SPEC_DIFF.md` A-2〜A-7 | 画面の通知履歴、起動時fetch、タイムラインは採用前の項目。通知を採用する場合は受け箱とは別に発生イベントと既読を保存し、タイムライン時刻はGitから取得する |
| `SEARCH_ANALYTICS.md` §2〜5 | 採用時のローカル表を `search_open(day, actor, query, path)`、`open(day, actor, path)`、`zero(day, actor, query)` の3関係とする。それぞれ列の組全体が主キーで、重複計上を防ぐ。検索経由の閲覧は最初の2表に同一トランザクションで記録する。順位・人日数は集計し、Phase 1のDDLには含めない |

参照した資料は `feat/documents-import-from-demo` のコミット `24900e9`。別ブランチの短いユースケース図も確認し、公開と取り込みの区別を照合した。[資料一式](https://github.com/liftengineercommunity/docs-plus/tree/24900e931831fc5d4aaec9cc342a7b27d6486b1780a9a8c490695983836debda/documents) · [別ブランチのユースケース図](https://github.com/liftengineercommunity/docs-plus/blob/9b1389fc776debe096434d8e2cd5153124167e518695b1a9fcb73fb8c817e22b/docx/use-case-diagram.md)
