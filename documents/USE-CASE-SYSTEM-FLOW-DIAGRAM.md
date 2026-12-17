---
title: docs+ の流れ（概要図）
tags: [docs+, 図, ユースケース]
summary: 書く・確認する・取り込む・探すの流れを 1 枚にした概要図。最初に見る。
related: [USE-CASE-DIAGRAM.md, SPEC.md]
---

# docs+ の流れ（概要図）

場面ごとのユースケース図は [USE-CASE-DIAGRAM.md](USE-CASE-DIAGRAM.md) にあります。

チームの文書を **AI が書き、リーダーが確認し、みんなで探して読む** までの流れです。

```mermaid
flowchart LR
  MEMBER["👤 ユーザー"]
  LEADER["👤 リーダー"]
  AI["🤖 AI<br/>（Claude など）"]

  subgraph LOCAL["docs+（各ユーザーのパソコン）"]
    UC1(["① 文書を書く"])
    UC2(["② 書き方のルールを守っているか調べる"])
    UC4(["④ 新しい文書を手元に取り込む"])
    UC5(["⑤ 文書を探して読む"])
  end

  subgraph STORE["文書の保管場所（今回は GitHub。将来は Notion・Obsidian なども）"]
    UC3(["③ 確認して正式な文書にする"])
  end

  MEMBER -->|"「これを文書にして」と頼む"| AI
  AI -->|"書く"| UC1
  UC1 -->|"書くたびに"| UC2
  UC2 -->|"守れていたら確認をお願いする"| UC3
  LEADER -->|"中身を見て OK を出す"| UC3
  UC3 -->|"新しい文書が届く"| UC4
  MEMBER -->|"「取り込んで」と OK を出す"| UC4
  MEMBER -->|"探す"| UC5
  AI -->|"探す・読む"| UC5

  classDef person fill:#ede7f6,stroke:#4527a0,color:#311b92,font-weight:bold
  classDef usecase fill:#ffffff,stroke:#333333,color:#111111
  class MEMBER,LEADER,AI person
  class UC1,UC2,UC3,UC4,UC5 usecase
```
