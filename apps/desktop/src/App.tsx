import { useCallback, useEffect, useRef, useState } from "react";
import { loadReviewDocuments, loadStartupStatus, refreshStatus } from "./api";
import type { Repository, ReviewDocument } from "./api";
import ConflictView from "./ConflictView";
import DocumentView from "./DocumentView";
import ReviewView from "./ReviewView";
import SearchView from "./SearchView";
import { FetchFailure, Notice, StatusLine } from "./presentation";
import { errorMessage } from "./useRequest";
import type { RequestState } from "./useRequest";
import "./App.css";

/** 左のペインに出すもの: 検索結果か、気にかけることの一覧 */
type ListView = "results" | "conflicts" | "review";

export default function App() {
  const [startup, setStartup] = useState<RequestState<Repository>>({ status: "loading" });
  const [refreshError, setRefreshError] = useState<string>();
  const [review, setReview] = useState<RequestState<ReviewDocument[]>>({ status: "idle" });
  const repository = startup.status === "success" ? startup.data : undefined;
  const loaded = repository !== undefined;

  const [draft, setDraft] = useState("");
  /** 確定した検索語（Enter・検索ボタンで確定したもの） */
  const [query, setQuery] = useState("");
  const [listView, setListView] = useState<ListView>("results");
  /** 右のペインで開いた文書の履歴。末尾が今開いている文書 */
  const [docHistory, setDocHistory] = useState<string[]>([]);
  const docPath = docHistory[docHistory.length - 1] as string | undefined;
  const docPane = useRef<HTMLElement>(null);

  // 古い応答で新しい結果を上書きしないための連番
  const statusSeq = useRef(0);
  const reviewSeq = useRef(0);

  const loadReview = useCallback(() => {
    const seq = ++reviewSeq.current;
    // 読み直しの間も前の件数と一覧を残す（初回だけ「確認中」を出す）
    setReview((previous) => (previous.status === "success" ? previous : { status: "loading" }));
    loadReviewDocuments().then(
      (data) => { if (seq === reviewSeq.current) setReview({ status: "success", data }); },
      (error: unknown) => {
        if (seq === reviewSeq.current) setReview({ status: "error", message: errorMessage(error) });
      },
    );
  }, []);

  useEffect(() => {
    const seq = ++statusSeq.current;
    loadStartupStatus().then(
      (data) => { if (seq === statusSeq.current) setStartup({ status: "success", data }); },
      (error: unknown) => {
        if (seq === statusSeq.current) setStartup({ status: "error", message: errorMessage(error) });
      },
    );
  }, []);

  useEffect(() => {
    if (loaded) loadReview();
  }, [loaded, loadReview]);

  // commit・push・sync はアプリの外で行うので、ウィンドウに戻ったら状態を読み直す
  useEffect(() => {
    if (!loaded) return;
    function refresh() {
      const seq = ++statusSeq.current;
      refreshStatus().then(
        (data) => {
          if (seq !== statusSeq.current) return;
          setStartup({ status: "success", data });
          setRefreshError(undefined);
        },
        (error: unknown) => {
          // 読み直せなくても、前の状態は残して理由だけ出す
          if (seq === statusSeq.current) setRefreshError(errorMessage(error));
        },
      );
      loadReview();
    }
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [loaded, loadReview]);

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

  function toggleList(view: Exclude<ListView, "results">) {
    setListView(listView === view ? "results" : view);
  }

  const conflicts = repository?.status.open_conflicts ?? [];
  const reviewCount = review.status === "success" ? review.data.length : undefined;
  const showResults = () => setListView("results");

  return (
    <div className="app">
      <header className="app-header">
        <h1>
          docs+
          {repository && <span className="app-sub">{repository.status.repo}</span>}
        </h1>
        {repository && (
          <>
            <StatusLine status={repository.status} asOf={repository.asOf} />
            <nav className="attention-nav" aria-label="気にかけること">
              <button
                type="button"
                className={"attention-button" + (conflicts.length > 0 ? " is-urgent" : "")}
                aria-pressed={listView === "conflicts"}
                onClick={() => toggleList("conflicts")}
              >
                要判断 <span className="attention-count">{conflicts.length}</span>
              </button>
              <button
                type="button"
                className={"attention-button" + (reviewCount ? " is-some" : "")}
                aria-pressed={listView === "review"}
                onClick={() => toggleList("review")}
              >
                確認が要る文書{" "}
                <span className="attention-count">
                  {reviewCount ?? (review.status === "error" ? "!" : "…")}
                </span>
              </button>
            </nav>
          </>
        )}
      </header>

      {repository && <FetchFailure asOf={repository.asOf} />}
      {refreshError && (
        <div className="banner">
          <Notice error={"状態を読み直せませんでした。前に読んだ状態を表示しています。\n" + refreshError} />
        </div>
      )}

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
            {listView === "conflicts" && (
              <ConflictView
                conflicts={conflicts}
                openDocument={openDocument}
                selectedPath={docPath}
                back={showResults}
              />
            )}
            {listView === "review" && (
              <ReviewView review={review} openDocument={openDocument} selectedPath={docPath} back={showResults} />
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
