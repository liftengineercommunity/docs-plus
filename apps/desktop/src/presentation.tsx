import type { AsOf } from "./api";

const dateFormatter = new Intl.DateTimeFormat("ja-JP", {
  dateStyle: "medium",
  timeStyle: "short",
});

export const formatDate = (date: Date | number) => dateFormatter.format(date);

export function Notice({ error }: { error: string }) {
  return <p role="alert" className="notice">{error}</p>;
}

/** ヘッダーの状態行。手元の commit と、origin を確認した時刻と成否を小さく出す */
export function Freshness({ asOf }: { asOf: AsOf }) {
  const fetchedAt = asOf.fetched_at ? formatDate(new Date(asOf.fetched_at)) : "未確認";
  const outcome = { ok: "確認済み", failed: "確認失敗", not_yet: "未確認" }[asOf.fetch_status];
  const branch = asOf.ref?.replace(/^refs\/heads\//, "") ?? "公開ブランチなし";
  return (
    <p className="index-status">
      {branch}
      {asOf.commit && <> @ <code title={asOf.commit}>{asOf.commit.slice(0, 8)}</code></>}
      {" ・ "}origin {outcome}（{fetchedAt}）
    </p>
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
