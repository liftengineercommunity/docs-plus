import { useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { loadDocument } from "./api";
import type { DocDetail, DocRef, OpenDocument } from "./api";
import { Notice, Tags, formatDate } from "./presentation";
import { errorMessage, useRequest } from "./useRequest";

export default function DocumentView({ path, openDocument, back }: {
  path?: string; openDocument: OpenDocument; back?: () => void;
}) {
  const [text, setText] = useState(path ?? "");
  const response = useRequest(path ?? null, loadDocument);
  const result = response.status === "success" ? response.data : undefined;
  const doc = result?.docs[0];
  return (
    <section aria-label="文書詳細">
      {back && <button type="button" className="text-button back" onClick={back}>← 戻る</button>}
      {!doc && <h2>文書を開く</h2>}
      <form className="field" onSubmit={(event) => {
        event.preventDefault();
        if (text.trim()) openDocument(text.trim());
      }}>
        <label htmlFor="doc-path">文書フォルダ内のパス</label>
        <div>
          <input id="doc-path" required placeholder="例 guide/intro.md" value={text}
            onChange={(event) => setText(event.currentTarget.value)} />
          <button type="submit" disabled={!text.trim()}>開く</button>
        </div>
      </form>
      {response.status === "loading" && <p role="status">文書を読み込み中…</p>}
      {response.status === "error" && <Notice error={response.message} />}
      {result?.missing?.length ? <Notice error={path + " は見つかりませんでした。"} /> : null}
      {result?.not_fetched?.length ? <Notice error={path + " はサイズの上限を超えています。"} /> : null}
      {doc && <DocumentBody doc={doc} openDocument={openDocument} />}
    </section>
  );
}

function Related({ title, docs, openDocument }: {
  title: string; docs: DocRef[]; openDocument: OpenDocument;
}) {
  return (
    <section className="relations">
      <h3>{title}</h3>
      {docs.length === 0 ? <p>ありません</p> : (
        <ul className="entries">
          {docs.map((doc) => (
            <li key={doc.path}>
              {doc.title === null ? <span>見つかりません</span> : (
                <button className="text-button" type="button" onClick={() => openDocument(doc.path)}>
                  {doc.title}
                </button>
              )}
              <code className="path">{doc.path}</code>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function DocumentBody({ doc, openDocument }: { doc: DocDetail; openDocument: OpenDocument }) {
  const [linkError, setLinkError] = useState<string>();
  return (
    <article>
      <h2>{doc.title}</h2>
      <code className="path">{doc.path}</code>
      <p>{doc.summary}</p>
      <Tags tags={doc.tags} />
      {doc.updated_at !== undefined && (
        <p className="freshness">更新 {formatDate(doc.updated_at * 1_000)}</p>
      )}
      {linkError && <Notice error={linkError} />}
      <div className="markdown">
        <Markdown skipHtml remarkPlugins={[remarkGfm]} components={{
          a: ({ href, children }) => {
            if (href && /^https?:\/\//i.test(href)) {
              return <a href={href} onClick={(event) => {
                event.preventDefault();
                openUrl(href).catch((error: unknown) => {
                  setLinkError("リンクを開けませんでした（" + errorMessage(error) + "）");
                });
              }}>{children}</a>;
            }
            const path = href ? markdownDocPath(doc.path, href) : undefined;
            return path
              ? <button type="button" className="text-button" onClick={() => openDocument(path)}>{children}</button>
              : <>{children}</>;
          },
          img: ({ alt }) => <>{alt}</>,
        }}>{doc.body}</Markdown>
      </div>
      <Related title="関連文書" docs={doc.related} openDocument={openDocument} />
      <Related title="この文書を参照している文書" docs={doc.backlinks} openDocument={openDocument} />
    </article>
  );
}

function markdownDocPath(current: string, href: string): string | undefined {
  if (/^(?:[a-z][\w+.-]*:|\/|#)/i.test(href)) return;

  const [encodedPath] = href.split(/[?#]/, 1);
  let relativePath: string;
  try {
    relativePath = decodeURIComponent(encodedPath);
  } catch {
    return;
  }
  if (relativePath.startsWith("/") || relativePath.includes("\\") || !/\.md$/i.test(relativePath)) return;

  const segments = current.split("/").slice(0, -1);
  for (const segment of relativePath.split("/")) {
    if (!segment || segment === ".") continue;
    if (segment === "..") {
      if (segments.length === 0) return;
      segments.pop();
    } else {
      segments.push(segment);
    }
  }
  return segments.join("/");
}
