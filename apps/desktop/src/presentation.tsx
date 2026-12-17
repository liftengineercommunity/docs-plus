import type { AsOf, Status } from "./api";

const dateFormatter = new Intl.DateTimeFormat("ja-JP", {
  dateStyle: "medium",
  timeStyle: "short",
});

export const formatDate = (date: Date | number) => dateFormatter.format(date);

export function Notice({ error }: { error: string }) {
  return <p role="alert" className="notice">{error}</p>;
}

/** ヘッダーの状態行。脇役なので小さく薄く出し、気にかけることのある数字だけ色を付ける */
export function StatusLine({ status, asOf }: { status: Status; asOf: AsOf }) {
  const fetchedAt = asOf.fetched_at ? formatDate(new Date(asOf.fetched_at)) : "未確認";
  const outcome = { ok: "確認済み", failed: "確認失敗", not_yet: "未確認" }[asOf.fetch_status];
  const ahead = status.origin_ahead;
  const mine = status.my_branches;
  const stages = ([
    ["未 push", mine.local_only],
    ["レビュー待ち", mine.pushed],
    ["マージ済み", mine.merged_on_origin],
    ["取り込み済み", mine.synced],
  ] as const).filter(([, count]) => count > 0);
  return (
    <p className="index-status">
      <span>
        公開ブランチ {status.public_branch}
        {asOf.commit
          ? <> @ <code title={asOf.commit}>{asOf.commit.slice(0, 8)}</code></>
          : "（手元になし）"}
      </span>
      <span>文書フォルダ {status.docs_dir ? status.docs_dir + "/" : "リポジトリ全体"}</span>
      <span className={asOf.fetch_status === "failed" ? "is-issue" : undefined}>
        origin {outcome}（{fetchedAt}）
      </span>
      <span>文書 {status.docs.total} 件{docBreakdown(status.docs)}</span>
      <span className={status.docs.with_issues > 0 ? "is-issue" : undefined}>
        問題のある文書 {status.docs.with_issues} 件
      </span>
      {ahead === null && <span>origin との差分は確認できません</span>}
      {ahead && ahead.commits > 0 && (
        <span className="is-stale">
          origin が {ahead.commits} コミット先（文書を変えたもの {ahead.doc_commits}）
          {asOf.fetch_status === "failed" && "・前回の確認時点"}
        </span>
      )}
      {ahead && ahead.local_only_commits > 0 && <span>手元だけのコミット {ahead.local_only_commits}</span>}
      <span>
        自分のブランチ {stages.length === 0 ? "なし" : stages.map(([label, count]) => label + " " + count).join("・")}
      </span>
    </p>
  );
}

/** 索引に入っていない・既定で出さない文書の内訳。0 件のものは省く */
function docBreakdown(docs: Status["docs"]) {
  const parts = ([
    ["archived", docs.archived],
    [".docsplusignore で除外", docs.ignored],
    ["読めずに除外", docs.skipped],
  ] as const).filter(([, count]) => count > 0);
  return parts.length === 0 ? "" : "（" + parts.map(([label, count]) => label + " " + count).join("・") + "）";
}

/** 文書の状態の印（archived・問題あり）。タグと別の種類だと分かるよう、角ばった枠で出す */
export function DocBadges({ doc }: { doc: { archived?: boolean; has_issues?: boolean } }) {
  return (
    <>
      {doc.archived && <span className="badge">archived</span>}
      {doc.has_issues && <span className="badge badge-issue">問題あり</span>}
    </>
  );
}

/** origin を確認できなかったことを、ヘッダーの下に目立つ形で出す（隠さない） */
export function FetchFailure({ asOf }: { asOf: AsOf }) {
  if (asOf.fetch_status !== "failed") return null;
  return (
    <p role="alert" className="fetch-failure">
      origin から取得できませんでした。手元の内容を表示しています。
      {asOf.fetch_error && <span className="fetch-reason">{asOf.fetch_error}</span>}
    </p>
  );
}
