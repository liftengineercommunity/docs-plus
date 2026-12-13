import { loadReviewDocuments } from "./api";
import type { OpenDocument } from "./api";
import { Notice } from "./presentation";
import { useRequest } from "./useRequest";

export default function ReviewView({ openDocument }: { openDocument: OpenDocument }) {
  const review = useRequest("review", loadReviewDocuments);

  return (
    <section aria-labelledby="review-heading">
      <h2 id="review-heading">古くなっていないか確認が要る文書</h2>
      {review.status === "loading" && <p role="status">変更を確認中…</p>}
      {review.status === "error" && <Notice error={review.message} />}
      {review.status === "success" && (
        review.data.length === 0 ? <p>確認が要る文書はありません</p> : (
          <ul className="entries">
            {review.data.map((doc) => (
              <li key={doc.path}>
                <button className="text-button" type="button" onClick={() => openDocument(doc.path)}>
                  {doc.title}
                </button>
                <code className="path">{doc.path}</code>
                <p>関連する変更 ／ {doc.changed_paths.join("、")}</p>
              </li>
            ))}
          </ul>
        )
      )}
    </section>
  );
}
