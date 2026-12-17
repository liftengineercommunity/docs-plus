import { useEffect, useRef } from "react";
import { previewSync } from "./api";
import type { OpenDocument } from "./api";
import { Notice } from "./presentation";
import { useRequest } from "./useRequest";

/**
 * 取り込み待ちの文書と事前チェック（SPEC_DIFF A-7）。画面は表示するだけで、取り込みの操作はしない。
 * 事前チェックは fetch するので、一覧を開いたときに 1 回だけ行う。
 */
export default function SyncView({ openDocument, selectedPath, back, onChecked }: {
  openDocument: OpenDocument; selectedPath?: string; back: () => void;
  /** 事前チェックで fetch したあとに呼ぶ。ヘッダーの「取り込み N」と状態行を同じ時点にそろえる */
  onChecked: () => void;
}) {
  const preview = useRequest("sync", previewSync);
  const checked = preview.status === "success" || preview.status === "error";
  const onCheckedRef = useRef(onChecked);
  onCheckedRef.current = onChecked;
  useEffect(() => {
    if (checked) onCheckedRef.current();
  }, [checked]);

  return (
    <section aria-labelledby="sync-heading">
      <div className="attention-head">
        <button type="button" className="link-button" onClick={back}>← 検索結果に戻る</button>
        <h2 id="sync-heading">取り込み</h2>
        <p className="hint">
          origin の公開ブランチにあって、手元にまだ無い変更です。取り込むときは、メンバーの了承を得てから AI クライアントで sync してください。
        </p>
      </div>
      {preview.status === "loading" && <div className="placeholder" role="status">origin を確認しています…</div>}
      {preview.status === "error" && (
        <div className="placeholder" role="alert">
          <p>取り込みの状況を確かめられませんでした。</p>
          <p className="hint">{preview.message}</p>
        </div>
      )}
      {preview.status === "success" && (
        <>
          <div className="sync-check">
            {preview.data.blocked && <Notice error={"今は取り込めません。\n" + preview.data.blocked} />}
            {preview.data.check?.status === "up_to_date" && <p>手元は origin と同じです。取り込み待ちはありません。</p>}
            {preview.data.check?.status === "dry_run" && (
              <p>
                {preview.data.check.commits} コミット（文書を変えたもの {preview.data.check.doc_commits}）を
                ff-only で取り込めます。
              </p>
            )}
          </div>
          {preview.data.incoming.length > 0 && (
            <>
              <p className="result-count">変わった文書 {preview.data.incoming.length} 件</p>
              <ul className="result-list">
                {preview.data.incoming.map((doc) => (
                  <li key={doc.path}>
                    {doc.title === null ? (
                      <div className="result-item">
                        <span className="result-title">{doc.path}</span>
                        <span className="result-line">
                          {/* 手元の索引に無くても（.docsplusignore・読めない frontmatter）、origin で消されたなら消える */}
                          {doc.deleted
                            ? "origin で消された文書です（取り込むと手元からも消えます）"
                            : "手元にまだ無い文書です（取り込むと読めます）"}
                        </span>
                      </div>
                    ) : (
                      <button
                        type="button"
                        className="result-item"
                        aria-current={doc.path === selectedPath ? "true" : undefined}
                        onClick={() => openDocument(doc.path)}
                      >
                        <span className="result-title">{doc.title}</span>
                        <span className="result-line">
                          {doc.deleted
                            ? "origin で消された文書です。手元の版を開きます（取り込むと手元からも消えます）"
                            : "手元の版を開きます（取り込むと内容が変わります）"}
                        </span>
                        <span className="result-path">{doc.path}</span>
                      </button>
                    )}
                  </li>
                ))}
              </ul>
            </>
          )}
        </>
      )}
    </section>
  );
}
