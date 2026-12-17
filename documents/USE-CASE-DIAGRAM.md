---
title: docs+ ユースケース図
tags: [docs+, 図, ユースケース]
summary: 誰が何のために docs+ を使うかを、場面ごとのユースケース図にまとめる。
related: [USE-CASE-SYSTEM-FLOW-DIAGRAM.md, SPEC.md]
---

# docs+ ユースケース図

docs+ を「誰が・何のために使うか」を、ユースケース図にまとめたものです。
範囲は SPEC の Phase 1・Phase 2 に加えて、人間向けの画面（SPEC_DIFF）と analytics（SEARCH_ANALYTICS）まで含みます。

- 仕様の正本: [SPEC.md](SPEC.md)
- モックと SPEC の違い（画面の追加など）: [SPEC_DIFF.md](SPEC_DIFF.md)
- analytics: [SEARCH_ANALYTICS.md](SEARCH_ANALYTICS.md)

---

## 0. 図の読み方

Mermaid にはユースケース図の専用記法が無いため、flowchart で次のように表しています。

| 形・線 | 意味 |
|---|---|
| 四角（紫） | アクター（docs+ を使う人・外部システム） |
| 角の丸い楕円 | ユースケース（docs+ でできること） |
| 大きな枠 | システムの境界（`docs+（各メンバーのローカル）` / `GitHub 上の操作`） |
| 実線の矢印 | アクターがユースケースを使う。ラベルは使う経路（MCP・CLI・画面など） |
| 点線 `«include»` | 元のユースケースが、矢印の先を**必ず**含む |
| 点線 `«extend»` | 矢印の元が、矢印の先の**条件つきの追加**である |
| 点線 `汎化` | 矢印の元は、矢印の先の一種である |

ユースケースの色は、出どころと確度を表します。

| 色 | 区分 |
|---|---|
| 白 | SPEC の Phase 1（ハッカソンで作る） |
| 青 | 人間向けの画面で追加したもの（SPEC_DIFF の A と、SPEC 5.10 のスター。採否は SPEC_DIFF E・OPEN_DECISIONS #18 で決定済み。採らなかった受け箱・通知は描かない） |
| 灰・破線 | SPEC の Phase 2 |
| 橙 | analytics（採用済み。OPEN_DECISIONS #9。SPEC 5.2 の関連度に行動の値の倍率を掛ける） |
| 橙・破線 | analytics のうち、まだ案のもの（第3章の「最近よく読まれている文書を見る」。検索語が空のときの一覧に並べるかは決まっていない） |
| 緑 | GitHub 上の操作（docs+ の機能ではない） |

### アクター

アクターは、組織での立場（開発者・リーダーなど）ではなく、**docs+ に対してどの役割で関わるか**で分けています。同じ人でも、検索するときは「利用者」、PR を見るときは「レビュアー」として現れます。

| アクター | 説明 |
|---|---|
| 利用者 | docs+ を自分のローカルに入れて使う人間。検索コマンドと確認用の画面を使う。文書は書かず、AI への依頼・承認と確認を行う |
| レビュアー | docs+ が作った PR を GitHub 上でレビュー・マージする役割（SPEC の「リーダー」が担う）。利用者の一種 |
| AI クライアント | Claude 等。MCP（stdio）で docs+ の読み書き・取り込みを行う |
| CI | 文書を置いているリポジトリの PR ごとに `docs+ audit` を走らせる。GitHub Actions で動かす想定で、ワークフローは `docs+ init` が出力するサンプルを各チームが置く（SPEC 5.6・5.9）。人が GitHub 上で直接編集した文書にも、作法と秘密情報の検査を PR の時点で効かせるため |
| GitHub | 文書を置いているリポジトリ（コードと同じリポジトリ）の origin。docs+ の唯一の通信先 |
| 時間 | Phase 2 の常駐役 `docs+ watch` の起点（一定間隔での検知） |

人間と AI クライアントの会話（依頼・承認）は docs+ の外で起きます。図では、人間から docs+ のユースケースへの線に「依頼」「承認（AI クライアント上で）」と書いて表しています。

---

## 1. 全体図

```mermaid
flowchart LR
  USER["利用者"]
  REVIEWER["レビュアー"]
  CI["CI<br/>（GitHub Actions）"]
  AI["AI クライアント<br/>（MCP）"]
  TIMER["時間<br/>（docs+ watch）"]
  GH["GitHub<br/>（origin）"]

  subgraph SYS["docs+（各メンバーのローカル）"]
    U_init(["導入する"])
    U_search(["文書を検索・参照する"])
    U_status(["状態を確認する"])
    U_write(["文書を作成・更新・削除する"])
    U_detect(["変更を検知する"])
    U_sync(["変更を取り込む"])
    U_audit(["作法を監査する"])
    U_health(["定期健診をする"])
    U_analytics(["検索の行動を順位に生かす"])
  end

  subgraph GHOPS["GitHub 上の操作（docs+ の外）"]
    G_pr(["PR をレビューしてマージする"])
  end

  REVIEWER -. "汎化" .-> USER

  USER -->|"CLI"| U_init
  USER -->|"検索コマンド・画面"| U_search
  USER -->|"画面"| U_status
  USER -->|"承認（AI クライアント上で）"| U_sync
  USER -->|"CLI・画面"| U_audit
  USER -->|"依頼"| U_health
  REVIEWER --> G_pr
  CI -->|"PR ごと"| U_audit

  AI -->|"search / list / get"| U_search
  AI -->|"status"| U_status
  AI -->|"add / update / delete"| U_write
  AI -->|"sync"| U_sync
  AI --> U_health
  TIMER --> U_detect

  U_search -.->|"«include»"| U_detect
  U_write -.->|"«include»"| U_detect
  U_search -.->|"«include»"| U_analytics
  U_health -.->|"«include»"| U_write

  U_init -->|"初期コミットの push"| GH
  U_detect --> GH
  U_write -->|"push"| GH
  U_sync --> GH
  U_analytics --> GH
  U_write -.->|"PR を作る"| G_pr

  classDef actor fill:#ede7f6,stroke:#4527a0,color:#311b92,font-weight:bold
  classDef uc fill:#ffffff,stroke:#333333,color:#111111
  classDef screen fill:#e3f2fd,stroke:#1565c0,color:#0d47a1
  classDef p2 fill:#f5f5f5,stroke:#757575,stroke-dasharray:5 3,color:#424242
  classDef plan fill:#fff3e0,stroke:#e65100,color:#bf360c
  classDef ext fill:#e8f5e9,stroke:#2e7d32,color:#1b5e20
  class USER,REVIEWER,CI,AI,GH actor
  class TIMER actor
  class U_init,U_search,U_status,U_write,U_detect,U_sync,U_audit uc
  class U_health p2
  class U_analytics plan
  class G_pr ext
```

- 受け箱と通知はやめました（OPEN_DECISIONS #21・SPEC_DIFF A-3）。origin の先行や自分の変更の stage は、「状態を確認する」（`status`）でその場で伝えます。
- 時間（`docs+ watch`）は Phase 2 の常駐役です。Phase 1 は lazy fetch だけで検知を成り立たせます（SPEC 5.4）。

---

## 2. 導入

```mermaid
flowchart LR
  USER["利用者"]
  GH["GitHub<br/>（origin）"]

  subgraph SYS["docs+（各メンバーのローカル）"]
    I1(["docs+ init で導入する"])
    I2(["前提条件の4点を案内する"])
    I3(["今いるコードのリポジトリに<br/>設定ファイルを作る"])
    I4(["MCP 登録の設定例を出力する"])
    I5(["PR で audit を走らせる<br/>GitHub Actions のサンプルを出力する"])
    I6(["初期コミットを提案する<br/>（空のリポジトリのとき）"])
    I7(["導入の案内を画面で見る"])
    I8(["analytics の push を許す<br/>ブランチ保護の設定を案内する"])
  end

  USER -->|"CLI"| I1
  USER -->|"画面"| I7
  I1 -.->|"«include»"| I2
  I1 -.->|"«include»"| I3
  I1 -.->|"«include»"| I4
  I1 -.->|"«include»"| I5
  I6 -.->|"«extend»"| I1
  I1 -.->|"«include»"| I8
  I6 -->|"push"| GH

  classDef actor fill:#ede7f6,stroke:#4527a0,color:#311b92,font-weight:bold
  classDef uc fill:#ffffff,stroke:#333333,color:#111111
  classDef screen fill:#e3f2fd,stroke:#1565c0,color:#0d47a1
  classDef plan fill:#fff3e0,stroke:#e65100,color:#bf360c
  class USER,GH actor
  class I1,I2,I3,I4,I5,I6 uc
  class I7 screen
  class I8 plan
```

- 前提条件の4点: ①コードのリポジトリ（GitHub）がある ②公開ブランチに1コミット以上ある ③git 認証が済んでいる ④レビュー担当者（SPEC のリーダー）が決まっている（SPEC 5.9）。
- init はネットワークに出ません（fetch・push をしない）。GitHub につながるのは、利用者が push する初期コミットだけです。
- 「変更は PR を通す」原則の例外は 2 つです。初期コミット（SPEC 5.9）と、analytics の記録の main への push（SPEC 5.10・第7章）です。
- ブランチ保護で main への push を PR 必須にしているリポジトリでは、`.docs-plus/analytics/` への push を許す設定が要ります。init の案内に書きます（SPEC 5.9）。

---

## 3. 読む（検索・参照）

```mermaid
flowchart LR
  USER["利用者"]
  AI["AI クライアント<br/>（MCP）"]

  subgraph SYS["docs+（各メンバーのローカル）"]
    R1(["文書を検索する"])
    R2(["文書の一覧を見る"])
    R3(["文書の本文を読む"])
    R4(["状態を確認する"])
    R6(["タグ・フォルダで絞り込む"])
    R7(["変わっていなければ本文を省く<br/>（if_not_changed_since）"])
    R8(["過去の版・ブランチの版を読む（ref）"])
    R9(["複数の文書をまとめて読む"])
    R10(["必要なら lazy fetch する"])
    S1(["検索語が空のとき文書の一覧を<br/>新しい順・パス順で見る"])
    S2(["文書にスターを付ける・外す"])
    S3(["スターの一覧を見る"])
    A1(["検索の行動を記録する"])
    A2(["行動の値で順位を補正する"])
    A3(["この語で探した人が開いた文書を見る"])
    A4(["最近よく読まれている文書を見る（案）"])
  end

  USER -->|"検索コマンド・画面"| R1
  USER -->|"画面"| R2
  USER -->|"画面"| R3
  USER -->|"画面"| R4
  USER -->|"画面"| S1
  USER -->|"画面"| S2
  USER -->|"画面"| S3
  USER -->|"画面"| A4
  AI -->|"search"| R1
  AI -->|"list"| R2
  AI -->|"get"| R3
  AI -->|"status"| R4

  R6 -.->|"«extend»"| R1
  R7 -.->|"«extend»"| R3
  R8 -.->|"«extend»"| R3
  R9 -.->|"«extend»"| R3
  R1 -.->|"«include»"| R10
  S1 -.->|"«extend»"| R2
  S2 -.->|"«extend»"| R3
  A4 -.->|"«extend»"| S1

  R1 -.->|"«include»"| A1
  R3 -.->|"«include»"| A1
  R1 -.->|"«include»"| A2
  A3 -.->|"«extend»"| R1

  classDef actor fill:#ede7f6,stroke:#4527a0,color:#311b92,font-weight:bold
  classDef uc fill:#ffffff,stroke:#333333,color:#111111
  classDef screen fill:#e3f2fd,stroke:#1565c0,color:#0d47a1
  classDef plan fill:#fff3e0,stroke:#e65100,color:#bf360c
  classDef idea fill:#fff3e0,stroke:#e65100,stroke-dasharray:5 3,color:#bf360c
  class USER,AI actor
  class R1,R2,R3,R4,R6,R7,R8,R9,R10 uc
  class S1,S2,S3 screen
  class A1,A2,A3 plan
  class A4 idea
```

- MCP のツールはどれも、必要なら lazy fetch を行い、応答に鮮度情報 `as_of` を載せます（SPEC 5.4・5.7）。図では「文書を検索する」にだけ線を引き、ほかは省略しています。
- 人間も AI と同じ索引を、同じ「概要 → 本文」の流れで探します（SPEC 5.2）。
- 「文書を検索する」の検索は、スペース区切りの AND です（SPEC_DIFF B の値。SPEC_DIFF E で採用済み）。
- 画面は、検索語が空のとき文書の一覧を、並び順で選んだ順（新しい順が既定・パス順）で出します。モックのタイムライン（SPEC_DIFF A-6）にあたる表示は、今はこの一覧です。
- スターは自分だけに見える目印で、ローカルの SQLite に持ちます（SPEC 5.10・OPEN_DECISIONS #18）。文書詳細の ☆ で付け外しし、ヘッダーの「☆ スター」で一覧を見ます。
- 検索は公開ブランチだけを対象にします。レビュー中の変更まで広げる `include_drafts` は持たないことにしました（OPEN_DECISIONS #21(c)）。
- analytics では、検索の順位は「関連度 × 行動の値による倍率」になります（SEARCH_ANALYTICS 6.1）。「最近よく読まれている文書を見る」は、検索語が空のときの文書の一覧に、最近よく読まれている文書を並べるという案で、まだ決まっていません。AI 向けの `search` も同じ順位です。

---

## 4. 書く

```mermaid
flowchart LR
  AI["AI クライアント<br/>（MCP）"]
  USER["利用者"]
  REVIEWER["レビュアー"]
  GH["GitHub<br/>（origin）"]

  subgraph SYS["docs+（各メンバーのローカル）"]
    W0(["文書を書き込む"])
    W1(["文書を作成する（add）"])
    W2(["文書を更新する（update）"])
    W3(["文書を削除する（delete）"])
    W4(["直前に必ず fetch する"])
    W5(["作法を検証する<br/>（frontmatter・パス・summary 上限）"])
    W6(["秘密情報を検出する"])
    W7(["類似する文書と未マージの変更を示す<br/>（similar）"])
    W8(["自分のブランチに commit して push する"])
    W9(["PR 作成 URL と state を返す"])
    W10(["base（blob ハッシュ）を<br/>origin と比べる"])
    W11(["related の逆引きを警告する"])
    W12(["group で複数の文書を<br/>1つの PR にまとめる"])
    W13(["fetch 失敗時は<br/>ローカル commit まで進める"])
  end

  subgraph GHOPS["GitHub 上の操作（docs+ の外）"]
    G1(["PR をレビューしてマージする"])
  end

  USER -->|"依頼"| W0
  AI --> W1
  AI --> W2
  AI --> W3
  REVIEWER --> G1

  W1 -. "汎化" .-> W0
  W2 -. "汎化" .-> W0
  W3 -. "汎化" .-> W0
  W0 -.->|"«include»"| W4
  W0 -.->|"«include»"| W5
  W0 -.->|"«include»"| W6
  W0 -.->|"«include»"| W7
  W0 -.->|"«include»"| W8
  W0 -.->|"«include»"| W9
  W2 -.->|"«include»"| W10
  W3 -.->|"«include»"| W10
  W11 -.->|"«extend»"| W3
  W12 -.->|"«extend»"| W0
  W13 -.->|"«extend»"| W1

  W4 --> GH
  W8 -->|"push"| GH
  W9 -.->|"PR を作る"| G1

  classDef actor fill:#ede7f6,stroke:#4527a0,color:#311b92,font-weight:bold
  classDef uc fill:#ffffff,stroke:#333333,color:#111111
  classDef ext fill:#e8f5e9,stroke:#2e7d32,color:#1b5e20
  class AI,USER,REVIEWER,GH actor
  class W0,W1,W2,W3,W4,W5,W6,W7,W8,W9,W10,W11,W12,W13 uc
  class G1 ext
```

- 書くのは AI だけです。人間向けの画面には書く機能がありません（SPEC_DIFF D「検討の途中で外したもの」）。
- 書き込みは `git worktree` で行い、ローカルの公開ブランチには自分のコミットを載せません（SPEC 5.5）。
- `update` / `delete` は、fetch に失敗していると origin と比べられないため拒否します。`add` だけがローカルの commit まで進みます（SPEC 5.7）。
- PR がマージされて初めて正本になります。各メンバーのローカルに届くのは「取り込む」（第5章）の後です。

---

## 5. 検知と取り込み

```mermaid
flowchart LR
  AI["AI クライアント<br/>（MCP）"]
  USER["利用者"]
  TIMER["時間<br/>（docs+ watch）"]
  GH["GitHub<br/>（origin）"]

  subgraph SYS["docs+（各メンバーのローカル）"]
    D1(["変更を検知する（fetch）"])
    D2(["origin の先行を数える<br/>（origin_ahead）"])
    D3(["マージ済みかを内容で判定する"])
    D4(["origin の先行と<br/>自分の変更の stage を確かめる"])
    N5(["古くなっていないか<br/>確認が要る文書を見る"])
    N6(["取り込み待ちと事前チェックを見る"])
    Y1(["変更を取り込む（sync）"])
    Y2(["ff-only で merge して再索引する"])
    Y3(["取り込みの見込みを確かめる<br/>（dry_run）"])
    Y4(["復旧手順を示す<br/>（未コミット変更・分岐のとき）"])
  end

  AI -->|"lazy fetch"| D1
  USER -->|"画面の起動時"| D1
  TIMER -->|"常駐"| D1
  AI -->|"status"| D4
  USER -->|"画面"| D4
  USER -->|"画面"| N5
  USER -->|"画面"| N6
  AI -->|"sync"| Y1
  USER -->|"承認（AI クライアント上で）"| Y1

  D4 -.->|"«include»"| D2
  D4 -.->|"«include»"| D3
  N6 -.->|"«include»"| Y3
  Y1 -.->|"«include»"| Y2
  Y3 -.->|"«extend»"| Y1
  Y4 -.->|"«extend»"| Y1

  D1 --> GH
  Y1 --> GH

  classDef actor fill:#ede7f6,stroke:#4527a0,color:#311b92,font-weight:bold
  classDef uc fill:#ffffff,stroke:#333333,color:#111111
  classDef screen fill:#e3f2fd,stroke:#1565c0,color:#0d47a1
  classDef p2 fill:#f5f5f5,stroke:#757575,stroke-dasharray:5 3,color:#424242
  class AI,USER,GH actor
  class TIMER p2
  class D1,D2,D3,D4,Y1,Y2,Y3,Y4 uc
  class N5,N6 screen
```

- 取り込みの流れ: AI が `status` の `origin_ahead` で先行を伝える → 人間が承認する → AI が `sync` を実行する（SPEC 5.5）。画面の「取り込み」は事前チェック（dry_run）と変わった文書を見せるだけで、取り込みの操作はできません（SPEC_DIFF A-7）。
- 変更の概要は記録しません。origin の先行は、呼ばれたときに git から数えます（DB_DESIGN の Fetch）。
- 画面の起動時の fetch は SPEC_DIFF A-2 の追加です。ウィンドウに戻ったときは、読む操作と同じ lazy fetch です。
- 「時間（docs+ watch）」は Phase 2 です（灰色の破線）。
- 受け箱と通知はやめました（OPEN_DECISIONS #21・SPEC_DIFF A-3）。
- 「古くなっていないか確認が要る文書」は、Phase 2 の健診の対象の絞り込みを、一覧を出すだけの形で前倒ししたものです（SPEC_DIFF A-5）。

---

## 6. 保守（監査と定期健診）

```mermaid
flowchart LR
  USER["利用者"]
  CI["CI<br/>（GitHub Actions）"]
  AI["AI クライアント<br/>（MCP）"]
  GH["GitHub<br/>（origin）"]

  subgraph SYS["docs+（各メンバーのローカル）"]
    M1(["機械的に監査する（docs+ audit）"])
    M2(["作法の違反を検出する<br/>（frontmatter・表記ゆれ・リンク切れ・related の参照切れ）"])
    M3(["秘密情報を検出する"])
    M4(["監査の結果を画面で見る"])
    H1(["定期健診をする"])
    H2(["対象を差分で絞る<br/>（変わった文書・related・逆引き）"])
    H3(["意味的な矛盾・古さを検出する<br/>（similar の取りこぼしも拾う）"])
    H4(["修正案を PR にする（update）"])
    Z1(["0 件だった語から<br/>書くべき文書を見つける"])
  end

  USER -->|"CLI"| M1
  USER -->|"画面で実行"| M4
  CI -->|"PR ごと"| M1
  USER -->|"依頼"| H1
  AI --> H1
  AI --> Z1

  M1 -.->|"«include»"| M2
  M1 -.->|"«include»"| M3
  M4 -.->|"«include»"| M1
  H1 -.->|"«include»"| H2
  H1 -.->|"«include»"| H3
  H1 -.->|"«include»"| H4
  H4 -->|"push"| GH

  classDef actor fill:#ede7f6,stroke:#4527a0,color:#311b92,font-weight:bold
  classDef uc fill:#ffffff,stroke:#333333,color:#111111
  classDef screen fill:#e3f2fd,stroke:#1565c0,color:#0d47a1
  classDef p2 fill:#f5f5f5,stroke:#757575,stroke-dasharray:5 3,color:#424242
  classDef plan fill:#fff3e0,stroke:#e65100,color:#bf360c
  class USER,CI,AI,GH actor
  class M1,M2,M3 uc
  class M4 screen
  class H1,H2,H3,H4 p2
  class Z1 plan
```

- 矛盾対策の中心は「書く瞬間のチェック」（第4章の `similar` と秘密情報の検出）です。監査と健診はその安全網です（SPEC 5.6）。
- 秘密情報の検出は、書き込み（第4章）と監査で同じ仕組みを使います。
- 定期健診は Phase 2 です。起動は「人間が AI クライアントに依頼し、AI が MCP 経由で行う」と仮定しています（第8章）。修正案の PR 化は「文書を更新する（update）」の経路を使います。
- 「0 件だった語から書くべき文書を見つける」は analytics の機能です（SEARCH_ANALYTICS 6.5）。見つけた後は、第4章の経路で書きます。

---

## 7. analytics

```mermaid
flowchart LR
  USER["利用者"]
  AI["AI クライアント<br/>（MCP）"]
  GH["GitHub<br/>（main の<br/>.docs-plus/analytics/）"]

  subgraph SYS["docs+（各メンバーのローカル）"]
    R1(["文書を検索する"])
    R3(["文書の本文を読む"])
    R4(["状態を確認する"])
    D1(["変更を検知する（fetch）"])
    A1(["検索の行動を記録する<br/>（検索→開いた・開いた・0 件の語）"])
    A1s(["検索語の秘密情報を検出する"])
    A5(["自分の記録を main へ push する"])
    A6(["全員の値を読み込んで合算する"])
    A2(["行動の値で順位を補正する"])
    A3(["この語で探した人が開いた文書を見る"])
    A7(["0 件だった語を一覧する"])
    A8(["opt-out を設定する"])
    A9(["push の状況を確認する"])
  end

  USER -->|"検索コマンド・画面"| R1
  USER -->|"画面"| R3
  AI -->|"search"| R1
  AI -->|"get"| R3
  USER --> A7
  AI --> A7
  USER -->|"設定"| A8
  USER -->|"画面"| R4
  AI -->|"status"| R4

  R1 -.->|"«include»"| A1
  R3 -.->|"«include»"| A1
  A1 -.->|"«include»"| A1s
  R1 -.->|"«include»"| A2
  A2 -.->|"«include»"| A6
  A3 -.->|"«extend»"| R1
  A5 -.->|"«extend»"| D1
  A6 -.->|"«extend»"| D1
  A9 -.->|"«extend»"| R4

  A5 -->|"push"| GH
  A6 --> GH

  classDef actor fill:#ede7f6,stroke:#4527a0,color:#311b92,font-weight:bold
  classDef uc fill:#ffffff,stroke:#333333,color:#111111
  classDef plan fill:#fff3e0,stroke:#e65100,color:#bf360c
  class USER,AI,GH actor
  class R1,R3,R4,D1 uc
  class A1,A1s,A5,A6,A2,A3,A7,A8,A9 plan
```

- 白のユースケース（検索・本文・状態・検知）は、第3章・第5章と同じものです。analytics がどこに差し込まれるかを示すために再掲しています。
- 記録は検索・閲覧のたびにローカルの orphan ブランチ `docs-plus-analytics` に足すだけで（push しない）、main の `.docs-plus/analytics/<利用者名>.json` への push は fetch のついでに最短 1 時間おきに行います（SEARCH_ANALYTICS 4.5・4.6）。
- 画面は、検索結果から開いた文書に検索語を引き継ぐので確実に結びつきます。AI の `get` が検索から来たかは、直前の `search` の結果に含まれるパスを 10 分以内に読んだかで推定します（SEARCH_ANALYTICS 第3章）。
- opt-out しても、ほかの人の値を使った順位の補正は使えます（SEARCH_ANALYTICS 第7章）。

---

## 8. 図にするときに置いた仮定

文書どうしで書かれていないこと・食い違うことを、次のように決めて描いています。

| # | 論点 | 図での扱い |
|---|---|---|
| 1 | 定期健診（Phase 2）の起動方法が SPEC に無い | 人間が AI クライアントに依頼し、AI が MCP 経由で行う |
| 2 | SPEC_DIFF は画面を「人間が見るだけ」としている（SPEC_DIFF A-1）が、画面からも監査の実行・取り込みの事前チェック（fetch する）ができ（SPEC_DIFF A-7）、スター（SPEC 5.10・OPEN_DECISIONS #18）と検索の記録（SPEC 5.10・SEARCH_ANALYTICS 第3章）はローカルに書く | 「見るだけ」を「文書・作業ツリー・公開ブランチを変えない」と解釈し、これらもユースケースとして描く（監査は第6章、取り込みの事前チェックは第5章、スターは第3章、検索の記録は第3章・第7章） |
| 3 | analytics は検索の順位を変える（SPEC 5.2 の関連度に倍率を掛ける） | 採用済み（OPEN_DECISIONS #9）だが、出どころが分かるよう橙色で区別する |
| 4 | レビュアーによる PR のレビュー・マージは docs+ の機能ではない | docs+ の境界の外に「GitHub 上の操作」として描く |
| 5 | 人間と AI クライアントの会話（依頼・承認）は docs+ の外で起きる | 人間からユースケースへの線に「依頼」「承認（AI クライアント上で）」と書いて表す |
