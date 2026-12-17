import { Fragment, useEffect, useRef } from "react";
import type { AlsoOpened, OpenDocument } from "./api";
import { DocBadges, formatDate } from "./presentation";
import type { PagedState } from "./usePaged";

interface SearchViewProps {
  /** search: 検索結果、listing: 検索語が空のときの一覧 */
  mode: "search" | "listing";
  /** 検索の語。検索結果から開いた文書を、この語と結びつけて記録する */
  query?: string;
  state: PagedState;
  loadMore: () => void;
  selectedPath?: string;
  openDocument: OpenDocument;
}

/** 左のペインの結果一覧。末尾が見えたら続きを読み込む */
export default function SearchView({ mode, query, state, loadMore, selectedPath, openDocument }: SearchViewProps) {
  const fromQuery = mode === "search" ? query : undefined;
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
  const alsoOpened = (
    <AlsoOpenedList docs={page.alsoOpened} selectedPath={selectedPath}
      open={(path) => openDocument(path, fromQuery)} />
  );
  if (page.items.length === 0) {
    return (
      <>
        <div className="placeholder" role="status">
          <p>{mode === "search" ? "一致する文書がありません。" : "表示できる文書がありません。"}</p>
          <p className="hint">
            {mode === "search" ? "検索語を短くするか、" : ""}絞り込みの条件を外してみてください。
          </p>
        </div>
        {alsoOpened}
      </>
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
              onClick={() => openDocument(item.path, fromQuery)}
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
                <DocBadges doc={item} />
                {item.tags.map((tag) => <span key={tag} className="chip">{tag}</span>)}
                {item.updated_at !== undefined && (
                  <span className="meta-date">{formatDate(item.updated_at * 1_000)}</span>
                )}
                {item.signals && item.signals.reads_30d > 0 && (
                  <span className="reads" title="直近 30 日にこの文書を開いた人日（順位に使っています）">
                    ★ {personDays(item.signals.reads_30d)} 人日
                  </span>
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
      {alsoOpened}
    </>
  );
}

/** 人日は AI が 0.5 なので小数になりうる。小数第 1 位まで出す */
function personDays(value: number) {
  return String(Math.round(value * 10) / 10);
}

/** 検索語には一致しないが、同じ語で探した人が開いた文書（言い換えの補い。SEARCH_ANALYTICS 6.3） */
function AlsoOpenedList({ docs, selectedPath, open }: {
  docs: AlsoOpened[]; selectedPath?: string; open: (path: string) => void;
}) {
  if (docs.length === 0) return null;
  return (
    <section className="also-opened" aria-label="この語で探した人が開いた文書">
      <h2 className="also-opened-title">この語で探した人が開いた文書</h2>
      <ul>
        {docs.map((doc) => (
          <li key={doc.path}>
            <button
              type="button"
              className="pair-doc"
              aria-current={doc.path === selectedPath ? "true" : undefined}
              onClick={() => open(doc.path)}
            >
              <span className="result-title">{doc.title}</span>
              <span className="result-path">{doc.path} ・ {personDays(doc.query_opens)} 人日</span>
            </button>
          </li>
        ))}
      </ul>
    </section>
  );
}
