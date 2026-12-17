import type { OpenDocument, StarredDoc } from "./api";
import { DocBadges, formatDate } from "./presentation";
import type { RequestState } from "./useRequest";

/** 自分が付けたスターの一覧（付けた時刻が新しい順）。公開ブランチから消えた文書も、外すか決められるよう残す */
export default function StarView({ stars, openDocument, setStar, selectedPath, back }: {
  stars: RequestState<StarredDoc[]>;
  openDocument: OpenDocument;
  setStar: (path: string, starred: boolean) => void;
  selectedPath?: string;
  back: () => void;
}) {
  return (
    <section aria-labelledby="star-heading">
      <div className="attention-head">
        <button type="button" className="link-button" onClick={back}>← 検索結果に戻る</button>
        <h2 id="star-heading">☆ スター</h2>
        <p className="hint">自分だけに見える目印です。文書の ☆ で付け外しできます。</p>
      </div>
      {(stars.status === "loading" || stars.status === "idle") && (
        <div className="placeholder" role="status">読み込み中…</div>
      )}
      {stars.status === "error" && (
        <div className="placeholder" role="alert">
          <p>スターを読み込めませんでした。</p>
          <p className="hint">{stars.message}</p>
        </div>
      )}
      {stars.status === "success" && (
        stars.data.length === 0 ? <div className="placeholder">スターを付けた文書はありません。</div> : (
          <ul className="result-list">
            {stars.data.map((star) => (
              <li key={star.path}>
                {star.doc ? (
                  <button
                    type="button"
                    className="result-item"
                    aria-current={star.path === selectedPath ? "true" : undefined}
                    onClick={() => openDocument(star.path)}
                  >
                    <span className="result-title">{star.doc.title}</span>
                    {star.doc.summary && <span className="result-line">{star.doc.summary}</span>}
                    <span className="doc-meta">
                      <span className="result-path">{star.path}</span>
                      <DocBadges doc={star.doc} />
                      <span className="meta-date">☆ {formatDate(new Date(star.starred_at))}</span>
                    </span>
                  </button>
                ) : (
                  <div className="result-item is-missing">
                    <span className="result-title broken">{star.path}（公開ブランチにありません）</span>
                    <button type="button" className="link-button" onClick={() => setStar(star.path, false)}>
                      スターを外す
                    </button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        )
      )}
    </section>
  );
}
