import { Fragment, useEffect, useRef } from "react";
import type { OpenDocument } from "./api";
import { formatDate } from "./presentation";
import type { PagedState } from "./usePaged";

interface SearchViewProps {
  /** search: 検索結果、listing: 検索語が空のときの一覧 */
  mode: "search" | "listing";
  state: PagedState;
  loadMore: () => void;
  selectedPath?: string;
  openDocument: OpenDocument;
}

/** 左のペインの結果一覧。末尾が見えたら続きを読み込む */
export default function SearchView({ mode, state, loadMore, selectedPath, openDocument }: SearchViewProps) {
  const sentinel = useRef<HTMLLIElement>(null);
  const latestLoadMore = useRef(loadMore);
  useEffect(() => {
    latestLoadMore.current = loadMore;
  });
  const canLoadMore = state.status === "success" && state.page.nextOffset !== null
    && !state.loadingMore && !state.moreError;

  // 末尾（の少し手前）が見えたら続きを読み込む
  useEffect(() => {
    const element = sentinel.current;
    if (!element || !canLoadMore) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) latestLoadMore.current();
      },
      { rootMargin: "0px 0px 400px 0px" },
    );
    observer.observe(element);
    return () => observer.disconnect();
  }, [canLoadMore, state]);

  if (state.status === "idle" || state.status === "loading") {
    return <div className="placeholder" role="status">{mode === "search" ? "検索中…" : "読み込み中…"}</div>;
  }
  if (state.status === "error") {
    return (
      <div className="placeholder" role="alert">
        <p>{mode === "search" ? "検索できませんでした。" : "文書の一覧を読み込めませんでした。"}</p>
        <p className="hint">{state.message}</p>
      </div>
    );
  }

  const { page, loadingMore, moreError } = state;
  if (page.items.length === 0) {
    return (
      <div className="placeholder" role="status">
        <p>{mode === "search" ? "一致する文書がありません。" : "表示できる文書がありません。"}</p>
        <p className="hint">
          {mode === "search" ? "検索語を短くするか、" : ""}絞り込みの条件を外してみてください。
        </p>
      </div>
    );
  }

  const capped = mode === "search" && page.hasMore && page.nextOffset === null;
  return (
    <>
      <p className="result-count" role="status">
        {mode === "listing" && "文書の一覧 ・ "}
        {page.items.length} 件
        {page.nextOffset !== null && "表示中（続きはスクロールで読み込みます）"}
        {capped && "（上位 30 件まで表示しています。語を足して絞り込んでください）"}
      </p>
      <ul className="result-list">
        {page.items.map((item) => (
          <li key={item.path}>
            <button
              type="button"
              className="result-item"
              aria-current={item.path === selectedPath ? "true" : undefined}
              onClick={() => openDocument(item.path)}
            >
              <span className="result-title">{item.title}</span>
              {item.excerpt?.length ? (
                <span className="result-line">
                  {item.excerpt.map(({ text, hit }, index) => hit
                    ? <mark key={index}>{text}</mark>
                    : <Fragment key={index}>{text}</Fragment>)}
                </span>
              ) : item.summary && <span className="result-line">{item.summary}</span>}
              <span className="doc-meta">
                <span className="result-path">{item.path}</span>
                {item.archived && <span className="badge">archived</span>}
                {item.tags.map((tag) => <span key={tag} className="chip">{tag}</span>)}
                {item.updated_at !== undefined && (
                  <span className="meta-date">{formatDate(item.updated_at * 1_000)}</span>
                )}
              </span>
            </button>
          </li>
        ))}
        {(page.nextOffset !== null || moreError) && (
          <li ref={sentinel} className="load-more" aria-live="polite">
            {moreError ? (
              <>
                <span>続きを読み込めませんでした（{moreError}）。</span>
                <button type="button" className="link-button" onClick={loadMore}>もう一度読み込む</button>
              </>
            ) : loadingMore ? "読み込み中…" : (
              <button type="button" className="link-button" onClick={loadMore}>続きを読み込む</button>
            )}
          </li>
        )}
      </ul>
    </>
  );
}
