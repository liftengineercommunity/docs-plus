import { useEffect, useRef, useState } from "react";
import { loadStartupStatus } from "./api";
import DocumentView from "./DocumentView";
import ReviewView from "./ReviewView";
import SearchView from "./SearchView";
import { FetchFailure, Freshness } from "./presentation";
import { useRequest } from "./useRequest";
import "./App.css";

/** 左のペインに出すもの: 検索結果か、気にかけることの一覧 */
type ListView = "results" | "review";

export default function App() {
  const startup = useRequest("startup", loadStartupStatus);
  const repository = startup.status === "success" ? startup.data : undefined;
  const [draft, setDraft] = useState("");
  /** 確定した検索語（Enter・検索ボタンで確定したもの） */
  const [query, setQuery] = useState("");
  const [listView, setListView] = useState<ListView>("results");
  /** 右のペインで開いた文書の履歴。末尾が今開いている文書 */
  const [docHistory, setDocHistory] = useState<string[]>([]);
  const docPath = docHistory[docHistory.length - 1] as string | undefined;
  const docPane = useRef<HTMLElement>(null);

  useEffect(() => {
    docPane.current?.scrollTo(0, 0);
  }, [docPath]);

  function openDocument(path: string) {
    if (path === docPath) return;
    setDocHistory((previous) => [...previous, path]);
  }

  function goBack() {
    setDocHistory((previous) => previous.slice(0, -1));
  }

  return (
    <div className="app">
      <header className="app-header">
        <h1>
          docs+
          {repository && <span className="app-sub">{repository.status.repo}</span>}
        </h1>
        {repository && (
          <>
            <Freshness asOf={repository.asOf} />
            <nav className="attention-nav" aria-label="気にかけること">
              <button
                type="button"
                className="attention-button"
                aria-pressed={listView === "review"}
                onClick={() => setListView(listView === "review" ? "results" : "review")}
              >
                確認が要る文書
              </button>
            </nav>
          </>
        )}
      </header>

      {repository && <FetchFailure asOf={repository.asOf} />}

      <form className="search-form" role="search" onSubmit={(event) => {
        event.preventDefault();
        setQuery(draft.trim());
        setListView("results");
      }}>
        <label htmlFor="query" className="visually-hidden">検索語・タグ</label>
        <div className="search-row">
          <input
            id="query"
            type="search"
            placeholder="検索語・タグ（例 [api] 決済）"
            value={draft}
            disabled={!repository}
            onChange={(event) => setDraft(event.currentTarget.value)}
          />
          <button type="submit" disabled={!repository || !draft.trim()}>検索</button>
        </div>
      </form>

      {startup.status === "loading" && (
        <div className="placeholder" role="status">リポジトリを開き、origin を確認しています…</div>
      )}
      {startup.status === "error" && (
        <div className="placeholder" role="alert">
          <p>リポジトリを読み込めませんでした。</p>
          <p className="hint">{startup.message}</p>
        </div>
      )}
      {repository && (
        <div className="panes">
          <section className="pane pane-results" aria-label="一覧">
            {/* 一覧から戻ってきたときも、直前の検索結果を表示する。 */}
            <div hidden={listView !== "results"}>
              <SearchView query={query} selectedPath={docPath} openDocument={openDocument} />
            </div>
            {listView === "review" && (
              <ReviewView
                openDocument={openDocument}
                selectedPath={docPath}
                back={() => setListView("results")}
              />
            )}
          </section>
          <section className="pane pane-doc" aria-label="文書" ref={docPane}>
            <DocumentView
              key={docPath ?? ""}
              path={docPath}
              openDocument={openDocument}
              back={docHistory.length > 1 ? goBack : undefined}
            />
          </section>
        </div>
      )}
    </div>
  );
}
