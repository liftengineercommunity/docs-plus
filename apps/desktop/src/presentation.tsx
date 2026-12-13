import type { AsOf } from "./api";

const dateFormatter = new Intl.DateTimeFormat("ja-JP", {
  dateStyle: "medium",
  timeStyle: "short",
});

export const formatDate = (date: Date | number) => dateFormatter.format(date);

export function Notice({ error }: { error: string }) {
  return <p role="alert" className="notice">{error}</p>;
}

export function Freshness({ asOf }: { asOf: AsOf }) {
  const fetchedAt = asOf.fetched_at ? formatDate(new Date(asOf.fetched_at)) : "未確認";
  const outcome = { ok: "取得成功", failed: "取得失敗", not_yet: "未取得" }[asOf.fetch_status];
  return (
    <>
      <p className="freshness">
        手元 <code>{asOf.ref?.replace(/^refs\/heads\//, "") ?? "公開ブランチなし"}</code>
        {asOf.commit && <> ／ <code title={asOf.commit}>{asOf.commit.slice(0, 8)}</code></>}
        <span>origin {outcome} ／ {fetchedAt}</span>
      </p>
      {asOf.fetch_status === "failed" && (
        <Notice error={"origin から取得できませんでした。手元の内容を表示しています。"
          + (asOf.fetch_error ? "\n" + asOf.fetch_error : "")} />
      )}
    </>
  );
}

export function Tags({ tags }: { tags: string[] }) {
  return tags.length > 0 && (
    <ul className="tags" aria-label="タグ">
      {tags.map((tag) => <li key={tag}>{tag}</li>)}
    </ul>
  );
}
