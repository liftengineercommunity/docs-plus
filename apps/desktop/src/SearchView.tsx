import { Fragment, useMemo } from "react";
import { searchDocuments } from "./api";
import type { OpenDocument, SearchResult } from "./api";
import { formatDate } from "./presentation";
import { useRequest } from "./useRequest";

interface SearchViewProps {
  /** 確定した検索語。空なら、まだ何も検索していない */
  query: string;
  selectedPath?: string;
  openDocument: OpenDocument;
}

export default function SearchView({ query, selectedPath, openDocument }: SearchViewProps) {
  const input = useMemo(() => (query ? { query } : null), [query]);
  const search = useRequest(input, searchDocuments);

  if (search.status === "idle") {
    return (
      <div className="placeholder">
        <p>検索語を入れると、ここに結果を表示します。</p>
        <p className="hint">タグは [api] のように角かっこで囲んで指定できます。</p>
      </div>
    );
  }
  if (search.status === "loading") return <div className="placeholder" role="status">検索中…</div>;
  if (search.status === "error") {
    return (
      <div className="placeholder" role="alert">
        <p>検索できませんでした。</p>
        <p className="hint">{search.message}</p>
      </div>
    );
  }
  return (
    <SearchResults result={search.data.result} selectedPath={selectedPath} openDocument={openDocument} />
  );
}

function SearchResults({ result, selectedPath, openDocument }: {
  result: SearchResult; selectedPath?: string; openDocument: OpenDocument;
}) {
  if (result.hits.length === 0) {
    return <div className="placeholder" role="status">見つかりませんでした。</div>;
  }

  return (
    <>
      <p className="result-count" role="status">
        {result.hits.length} 件{result.has_more && "（上位 30 件）"}
      </p>
      <ul className="result-list">
        {result.hits.map((hit) => (
          <li key={hit.path}>
            <button
              type="button"
              className="result-item"
              aria-current={hit.path === selectedPath ? "true" : undefined}
              onClick={() => openDocument(hit.path)}
            >
              <span className="result-title">{hit.title}</span>
              <span className="result-line">
                {hit.excerpt
                  ? hit.excerpt.map(({ text, hit }, index) => hit
                    ? <mark key={index}>{text}</mark>
                    : <Fragment key={index}>{text}</Fragment>)
                  : hit.summary}
              </span>
              <span className="doc-meta">
                <span className="result-path">{hit.path}</span>
                {hit.tags.map((tag) => <span key={tag} className="chip">{tag}</span>)}
                {hit.updated_at !== undefined && (
                  <span className="meta-date">{formatDate(hit.updated_at * 1_000)}</span>
                )}
              </span>
            </button>
          </li>
        ))}
      </ul>
    </>
  );
}
