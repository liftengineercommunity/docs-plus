import type { AsOf, Status } from "./api";

interface StatusViewProps {
  status: Status;
  asOf: AsOf;
}

export default function StatusView({ status, asOf }: StatusViewProps) {
  const ahead = status.origin_ahead;
  const branches = status.my_branches;
  return (
    <section aria-labelledby="status-heading">
      <h2 id="status-heading">リポジトリの状態</h2>
      <dl className="stats">
        <div><dt>文書</dt><dd>{status.docs.total} 件</dd></div>
        <div><dt>公開ブランチ</dt><dd>{status.public_branch}</dd></div>
        <div><dt>文書フォルダ</dt><dd>{status.docs_dir || "リポジトリ全体"}</dd></div>
      </dl>

      <h3>公開ブランチの差分{ahead && asOf.fetch_status === "failed" && "（保存済みの情報）"}</h3>
      {ahead ? (
        <ul className="origin-summary">
          <li>
            {ahead.commits > 0
              ? <>origin が {ahead.commits} コミット先にあります（文書を変えたコミット {ahead.doc_commits} 件）。</>
              : "origin 側に新しいコミットはありません。"}
          </li>
          <li>手元にだけあるコミットは {ahead.local_only_commits} 件です。</li>
        </ul>
      ) : (
        <p>origin の公開ブランチとの差分を確認できません。</p>
      )}

      <h3>自分のブランチ</h3>
      <dl className="stats">
        <div><dt>未 push</dt><dd>{branches.local_only} 件</dd></div>
        <div><dt>レビュー待ち</dt><dd>{branches.pushed} 件</dd></div>
        <div><dt>マージ済み</dt><dd>{branches.merged_on_origin} 件</dd></div>
        <div><dt>取り込み済み</dt><dd>{branches.synced} 件</dd></div>
      </dl>
    </section>
  );
}
