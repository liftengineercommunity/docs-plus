import type { Conflict, OpenDocument } from "./api";
import { formatDate } from "./presentation";

/** 未解決の食い違いの一覧。判断は各自の AI クライアントで行うので、判断のボタンは置かない */
export default function ConflictView({ conflicts, openDocument, selectedPath, back }: {
  conflicts: Conflict[]; openDocument: OpenDocument; selectedPath?: string; back: () => void;
}) {
  return (
    <section aria-labelledby="conflict-heading">
      <div className="attention-head">
        <button type="button" className="link-button" onClick={back}>← 検索結果に戻る</button>
        <h2 id="conflict-heading">要判断</h2>
        <p className="hint">
          書き込みのときに見つかった、内容の食い違いです。判断は各自の AI クライアントで行ってください。この画面では見るだけです。
        </p>
      </div>
      {conflicts.length === 0 ? <div className="placeholder">判断を待っている食い違いはありません。</div> : (
        <ul className="attention-list">
          {conflicts.map((conflict) => (
            <li key={conflict.id} className="attention-item">
              <p className="attention-desc">{conflict.description}</p>
              <p className="meta-date">
                {formatDate(conflict.created_at_ms)}
                {conflict.decision === "defer" && <span className="chip">保留（リーダーがマージ前に決める）</span>}
              </p>
              <div className="attention-pair">
                {([["新しく書こうとした側", conflict.path_new], ["既存の側", conflict.path_old]] as const)
                  .map(([label, path]) => (
                    <button
                      key={label}
                      type="button"
                      className="pair-doc"
                      aria-current={path === selectedPath ? "true" : undefined}
                      onClick={() => openDocument(path)}
                    >
                      <span className="pair-label">{label}</span>
                      <span className="result-title">{path}</span>
                    </button>
                  ))}
              </div>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
