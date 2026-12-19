import { useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ComponentProps } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import Markdown from "react-markdown";
import type { ExtraProps } from "react-markdown";
import remarkGfm from "remark-gfm";
import { loadDocument } from "./api";
import type { DocDetail, DocRef, OpenDocument } from "./api";
import MermaidDiagram from "./MermaidDiagram";
import { DocBadges, Notice, formatDate } from "./presentation";
import { errorMessage, useRequest } from "./useRequest";

/** 文書の ☆。付いているかと、付け外しの操作。スターが読めていなければ undefined */
export interface StarControl {
  starred: (path: string) => boolean;
  setStar: (path: string, starred: boolean) => void;
}

export default function DocumentView({ path, fromQuery, openDocument, back, star }: {
  path?: string;
  /** 検索結果から開いたときの検索語（記録の結びつけに使う） */
  fromQuery?: string;
  openDocument: OpenDocument;
  back?: () => void;
  star?: StarControl;
}) {
  const input = useMemo(() => (path ? { path, fromQuery } : null), [path, fromQuery]);
  const response = useRequest(input, loadDocument);
  const result = response.status === "success" ? response.data : undefined;
  const doc = result?.docs[0];

  if (!path) return <OpenByPath openDocument={openDocument} />;
  return (
    <section aria-label="文書詳細">
      {response.status === "loading" && <div className="placeholder" role="status">読み込み中…</div>}
      {response.status === "error" && <Failure path={path} message={response.message} back={back} />}
      {result?.missing?.length ? <Failure path={path} message="見つかりませんでした。" back={back} /> : null}
      {result?.not_fetched?.length
        ? <Failure path={path} message="サイズの上限を超えています。" back={back} />
        : null}
      {doc && <DocumentBody doc={doc} openDocument={openDocument} back={back} star={star} />}
    </section>
  );
}

function BackButton({ back }: { back?: () => void }) {
  return back ? <button type="button" className="link-button back" onClick={back}>← 前の文書に戻る</button> : null;
}

function Failure({ path, message, back }: { path: string; message: string; back?: () => void }) {
  return (
    <div className="placeholder" role="alert">
      <BackButton back={back} />
      <p>文書を開けませんでした: {path}</p>
      <p className="hint">{message}</p>
    </div>
  );
}

/** まだ何も開いていないときの案内。パスを直接入れて開くこともできる */
function OpenByPath({ openDocument }: { openDocument: OpenDocument }) {
  const [text, setText] = useState("");
  return (
    <div className="placeholder">
      <p>結果から文書を選ぶと、ここに本文を表示します。</p>
      <form className="open-by-path" onSubmit={(event) => {
        event.preventDefault();
        if (text.trim()) openDocument(text.trim());
      }}>
        <label htmlFor="doc-path" className="hint">文書フォルダ内のパスで開く</label>
        <div className="search-row">
          <input id="doc-path" required placeholder="例 guide/intro.md" value={text}
            onChange={(event) => setText(event.currentTarget.value)} />
          <button type="submit" disabled={!text.trim()}>開く</button>
        </div>
      </form>
    </div>
  );
}

function Related({ id, title, docs, openDocument }: {
  id: string; title: string; docs: DocRef[]; openDocument: OpenDocument;
}) {
  return (
    <section className="doc-links" id={id}>
      <h3>{title}</h3>
      {docs.length === 0 ? <p className="hint">ありません</p> : (
        <ul>
          {docs.map((doc) => (
            <li key={doc.path}>
              {doc.title === null ? (
                <span className="broken" title="この文書は見つかりません">{doc.path}（リンク切れ）</span>
              ) : (
                <button className="link" type="button" onClick={() => openDocument(doc.path)}>
                  {doc.title}
                  <span className="link-path">{doc.path}</span>
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function DocumentBody({ doc, openDocument, back, star }: {
  doc: DocDetail; openDocument: OpenDocument; back?: () => void; star?: StarControl;
}) {
  const starred = star?.starred(doc.path) ?? false;
  const [linkError, setLinkError] = useState<string>();
  const sources = doc.sources ?? [];
  const linkCount = doc.related.length + doc.backlinks.length + sources.length;
  function openExternal(href: string) {
    openUrl(href).catch((error: unknown) => {
      setLinkError("リンクを開けませんでした（" + errorMessage(error) + "）");
    });
  }
  return (
    <article className="doc">
      <BackButton back={back} />
      <header className="doc-header">
        <div className="doc-title">
          <h2>{doc.title}</h2>
          {star && (
            <button
              type="button"
              className="star-toggle"
              aria-pressed={starred}
              title={starred ? "スターを外す" : "スターを付ける"}
              onClick={() => star.setStar(doc.path, !starred)}
            >
              <span aria-hidden="true">{starred ? "★" : "☆"}</span>
              <span className="visually-hidden">スター</span>
            </button>
          )}
        </div>
        <p className="doc-path">{doc.path}</p>
        <div className="doc-meta">
          <DocBadges doc={doc} />
          {doc.tags.map((tag) => <span key={tag} className="chip">{tag}</span>)}
          {doc.updated_at !== undefined && (
            <span className="meta-date">更新 {formatDate(doc.updated_at * 1_000)}</span>
          )}
        </div>
        {doc.summary && <p className="doc-summary">{doc.summary}</p>}
        {doc.issues?.length ? (
          <section aria-label="この文書の問題">
            <ul className="doc-issues">
              {doc.issues.map((issue) => <li key={issue}>{issue}</li>)}
            </ul>
          </section>
        ) : null}
      </header>
      {linkError && <Notice error={linkError} />}
      <div className="doc-body">
        <Markdown skipHtml remarkPlugins={[remarkGfm]} components={{
          a: ({ href, children }) => {
            if (href && /^https?:\/\//i.test(href)) {
              return <a href={href} onClick={(event) => {
                event.preventDefault();
                openExternal(href);
              }}>{children}</a>;
            }
            const path = href ? markdownDocPath(doc.path, href) : undefined;
            return path
              ? <button type="button" className="link" onClick={() => openDocument(path)}>{children}</button>
              : <>{children}</>;
          },
          img: ({ alt }) => <>{alt}</>,
          pre: MarkdownPre,
          table: MarkdownTable,
          td: MarkdownCell,
        }}>{doc.body}</Markdown>
      </div>
      <details className="doc-footer" open>
        <summary>関連文書・参照元・出典 <span className="doc-footer-count">{linkCount}</span></summary>
        <div className="doc-footer-body">
          <Related id="doc-related" title="関連文書" docs={doc.related} openDocument={openDocument} />
          <Related id="doc-backlinks" title="この文書を参照している文書" docs={doc.backlinks}
            openDocument={openDocument} />
          {sources.length > 0 && (
            <section className="doc-links" id="doc-sources">
              <h3>出典</h3>
              <ul>
                {sources.map((source) => (
                  <li key={source}>
                    {/^https?:\/\//i.test(source) ? (
                      <a className="link" href={source} onClick={(event) => {
                        event.preventDefault();
                        openExternal(source);
                      }}>{source}</a>
                    ) : source}
                  </li>
                ))}
              </ul>
            </section>
          )}
        </div>
      </details>
    </article>
  );
}

/**
 * 本文のコードブロック。```mermaid なら図にする。
 * 描画のたびに作る関数を渡すと、React は別の部品とみなして図を作り直し、Mermaid の描画を
 * 最初からやり直す（ズームや status の読み直しで App が描き直されるたびに重くなる）。
 * そのため、文書に依らないこの部品はモジュールの直下に置き、同じ関数を渡し続ける
 */
function MarkdownPre({ node, children }: ComponentProps<"pre"> & ExtraProps) {
  const source = node && mermaidSource(node);
  return source === undefined ? <pre>{children}</pre> : <MermaidDiagram source={source} />;
}

/**
 * 本文の表。本文の幅に収まらない表は、列を潰さずにその表だけ横にスクロールする。
 * はみ出すときだけ、キーボードでもスクロールできるようフォーカスを置ける（どの表にも止まると煩わしい）
 */
function MarkdownTable({ node, ...props }: ComponentProps<"table"> & ExtraProps) {
  const box = useRef<HTMLDivElement>(null);
  const [scrolls, setScrolls] = useState(false);
  useLayoutEffect(() => {
    const element = box.current;
    if (!element) return;
    // + 1: 幅は小数で測れるので、1px 未満のずれではスクロールにしない
    const update = () => setScrolls(element.scrollWidth > element.clientWidth + 1);
    const observer = new ResizeObserver(update);
    observer.observe(element);
    if (element.firstElementChild) observer.observe(element.firstElementChild);
    return () => observer.disconnect();
  }, []);
  return (
    <div ref={box} className="table-scroll" tabIndex={scrolls ? 0 : undefined}
      role={scrolls ? "region" : undefined} aria-label={scrolls ? tableLabel(node) : undefined}>
      <table {...props} />
    </div>
  );
}

/**
 * スクロールする表の箱の名前。スクリーンリーダーのランドマークの一覧で表どうしを見分けられるよう、
 * 1 行目の見出しを添える（どの表も同じ名前だと、一覧に同じ名前が並ぶ）
 */
function tableLabel(table: ExtraProps["node"]): string {
  const headers = (table ? findAll(table, "th") : []).map((th) => hastText(th).trim()).filter(Boolean);
  if (headers.length === 0) return "表（横にスクロールできます）";
  const names = headers.slice(0, 3).join("・") + (headers.length > 3 ? "…" : "");
  return `表: ${names}（横にスクロールできます）`;
}

/**
 * セルの最小の幅（em）。日本語は文字の間で折り返せるので、セルの最小の幅はもともと 1 文字しかなく、
 * 余りの幅が少ない列では 1 行 2〜3 文字で折り返す。短い文で 1 行が読める 6 文字分は残す
 */
const MIN_CELL_EM = 6;

/**
 * 本文の表のセル。最小の幅は MIN_CELL_EM か、セルの文字の幅の短いほう。どのセルにも同じ最小の幅を
 * 付けると、「#」や「決定」のような短い列まで広がり、表がすぐ横スクロールになる
 */
function MarkdownCell({ node, style, ...props }: ComponentProps<"td"> & ExtraProps) {
  // 全角は 1em、半角はおよそ 0.55em として、文字の幅を見積もる
  const width = [...(node ? hastText(node).trim() : "")].reduce((sum, char) => sum + (char.charCodeAt(0) > 0xff ? 1 : 0.55), 0);
  return <td {...props} style={{ ...style, minWidth: `${Math.min(MIN_CELL_EM, width)}em` }} />;
}

type HastNode = NonNullable<ExtraProps["node"]>["children"][number];

/** 要素の中の文字。入れ子の要素の端の空白も残すので、前後の空白は呼び出し側で落とす */
function hastText(node: HastNode | NonNullable<ExtraProps["node"]>): string {
  if (node.type === "text") return node.value;
  return "children" in node ? node.children.map(hastText).join("") : "";
}

function findAll(node: HastNode | NonNullable<ExtraProps["node"]>, tagName: string): HastNode[] {
  if (node.type === "element" && node.tagName === tagName) return [node];
  return "children" in node ? node.children.flatMap((child) => findAll(child, tagName)) : [];
}

function mermaidSource(pre: NonNullable<ExtraProps["node"]>): string | undefined {
  const [code] = pre.children;
  if (code?.type !== "element" || code.tagName !== "code") return;
  const className = code.properties.className;
  if (!Array.isArray(className) || !className.includes("language-mermaid")) return;
  return code.children.map((child) => (child.type === "text" ? child.value : "")).join("");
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
