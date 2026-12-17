import { loadReviewDocuments } from "./api";
import type { OpenDocument } from "./api";
import { useRequest } from "./useRequest";

export default function ReviewView({ openDocument, selectedPath, back }: {
  openDocument: OpenDocument; selectedPath?: string; back: () => void;
}) {
  const review = useRequest("review", loadReviewDocuments);

  return (
    <section aria-labelledby="review-heading">
      <div className="attention-head">
        <button type="button" className="link-button" onClick={back}>← 検索結果に戻る</button>
        <h2 id="review-heading">確認が要る文書</h2>
        <p className="hint">関連する文書が変わったので、古くなっていないか確かめてください。</p>
      </div>
      {review.status === "loading" && <div className="placeholder" role="status">変更を確認中…</div>}
      {review.status === "error" && (
        <div className="placeholder" role="alert">
          <p>確認が要る文書を読み込めませんでした。</p>
          <p className="hint">{review.message}</p>
        </div>
      )}
      {review.status === "success" && (
        review.data.length === 0 ? <div className="placeholder">確認が要る文書はありません。</div> : (
          <ul className="result-list">
            {review.data.map((doc) => (
              <li key={doc.path}>
                <button
                  type="button"
                  className="result-item"
                  aria-current={doc.path === selectedPath ? "true" : undefined}
                  onClick={() => openDocument(doc.path)}
                >
                  <span className="result-title">{doc.title}</span>
                  <span className="result-line">関連する変更: {doc.changed_paths.join("、")}</span>
                  <span className="result-path">{doc.path}</span>
                </button>
              </li>
            ))}
          </ul>
        )
      )}
    </section>
  );
}
