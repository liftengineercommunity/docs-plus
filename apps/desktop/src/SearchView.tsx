import { Fragment, useState } from "react";
import { searchDocuments } from "./api";
import type { AsOf, SearchResult } from "./api";
import { Freshness, Notice, Tags } from "./presentation";
import { useRequest } from "./useRequest";

interface SearchViewProps {
  asOf: AsOf;
}

export default function SearchView({ asOf }: SearchViewProps) {
  const [searchText, setSearchText] = useState("");
  const [submittedSearch, setSubmittedSearch] = useState<{ query: string } | null>(null);
  const search = useRequest(submittedSearch, searchDocuments);

  return (
    <>
      <h2>文書を検索</h2>
      <form className="field" onSubmit={(event) => {
        event.preventDefault();
        const query = searchText.trim();
        if (query) setSubmittedSearch({ query });
      }}>
        <label htmlFor="query">検索語・タグ</label>
        <div>
          <input
            id="query"
            type="search"
            placeholder="例 [api] 決済"
            required
            value={searchText}
            onChange={(event) => setSearchText(event.currentTarget.value)}
          />
          <button type="submit" disabled={!searchText.trim()}>検索</button>
        </div>
      </form>

      {search.status === "loading" && <p role="status">検索中…</p>}
      {search.status === "error" && <Notice error={search.message} />}
      <Freshness asOf={search.status === "success" ? search.data.asOf : asOf} />
      {search.status === "success" && (
        <SearchResults result={search.data.result} />
      )}
    </>
  );
}

function SearchResults({ result }: { result: SearchResult }) {
  if (result.hits.length === 0) return <p role="status">見つかりませんでした</p>;

  return (
    <>
      <p role="status">{result.hits.length} 件{result.has_more && "（上位 30 件）"}</p>
      <ul className="entries">
        {result.hits.map((hit) => (
          <li key={hit.path}>
            <h3 className="result-title">{hit.title}</h3>
            <code className="path">{hit.path}</code>
            <p>{hit.summary}</p>
            <Tags tags={hit.tags} />
            {hit.excerpt && (
              <p className="excerpt">
                {hit.excerpt.map(({ text, hit }, index) => hit
                  ? <mark key={index}>{text}</mark>
                  : <Fragment key={index}>{text}</Fragment>)}
              </p>
            )}
          </li>
        ))}
      </ul>
    </>
  );
}
