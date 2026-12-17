import { useMemo } from "react";
import { auditDocuments } from "./api";
import type { AuditFinding, OpenDocument } from "./api";
import { useRequest } from "./useRequest";

const KIND_LABEL: Record<AuditFinding["kind"], string> = {
  issue: "frontmatter・summary・秘密情報",
  skipped: "索引に入れられなかった文書",
  related: "related の参照切れ",
  link: "本文のリンク切れ",
  tag_variant: "タグの表記ゆれ",
};

/**
 * 監査の結果（docs+ audit・MCP の audit と同じもの）。直すのは各自の AI クライアントで行うので、ここでは見るだけ。
 * 一覧を開くたびに（作り直されるたびに）調べ直す。
 */
export default function AuditView({ openDocument, selectedPath, back }: {
  openDocument: OpenDocument; selectedPath?: string; back: () => void;
}) {
  const audit = useRequest("audit", auditDocuments);
  const groups = useMemo(() => {
    if (audit.status !== "success") return [];
    const byKind = new Map<AuditFinding["kind"], AuditFinding[]>();
    for (const finding of audit.data.findings) {
      byKind.set(finding.kind, [...(byKind.get(finding.kind) ?? []), finding]);
    }
    return [...byKind];
  }, [audit]);

  return (
    <section aria-labelledby="audit-heading">
      <div className="attention-head">
        <button type="button" className="link-button" onClick={back}>← 検索結果に戻る</button>
        <h2 id="audit-heading">監査</h2>
        <p className="hint">
          手元の公開ブランチの文書を機械的に確かめた結果です。直すときは、AI クライアントで文書を update してください。
        </p>
      </div>
      {audit.status === "loading" && <div className="placeholder" role="status">文書を確かめています…</div>}
      {audit.status === "error" && (
        <div className="placeholder" role="alert">
          <p>監査できませんでした。</p>
          <p className="hint">{audit.message}</p>
        </div>
      )}
      {audit.status === "success" && (
        <>
          <p className="result-count" role="status">
            {audit.data.doc_count} 件の文書を確かめ、問題 {audit.data.findings.length} 件
            {audit.data.commit && <>（<code title={audit.data.commit}>{audit.data.commit.slice(0, 8)}</code>）</>}
          </p>
          {groups.length === 0 ? <div className="placeholder">問題は見つかりませんでした。</div> : groups.map(([kind, findings]) => (
            <section key={kind} className="audit-group" aria-label={KIND_LABEL[kind]}>
              <h3 className="audit-kind">{KIND_LABEL[kind]}（{findings.length}）</h3>
              <ul className="result-list">
                {findings.map((finding, index) => (
                  <li key={finding.path + index}>
                    {finding.path ? (
                      <button
                        type="button"
                        className="result-item"
                        aria-current={finding.path === selectedPath ? "true" : undefined}
                        onClick={() => openDocument(finding.path)}
                      >
                        <span className="result-path">{finding.path}</span>
                        <span className="audit-message">{finding.message}</span>
                      </button>
                    ) : (
                      <div className="result-item">
                        <span className="audit-message">{finding.message}</span>
                      </div>
                    )}
                  </li>
                ))}
              </ul>
            </section>
          ))}
        </>
      )}
    </section>
  );
}
