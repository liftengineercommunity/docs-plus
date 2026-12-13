import { useEffect, useState } from "react";
import { loadStartupStatus } from "./api";
import DocumentView from "./DocumentView";
import ReviewView from "./ReviewView";
import SearchView from "./SearchView";
import StatusView from "./StatusView";
import { Freshness, Notice } from "./presentation";
import { useRequest } from "./useRequest";
import "./App.css";

type Page = "status" | "search" | "document" | "review";
type View = { page: Exclude<Page, "document"> } | { page: "document"; path?: string };

const tabs: { page: Page; label: string }[] = [
  { page: "status", label: "状態" },
  { page: "search", label: "検索" },
  { page: "document", label: "文書" },
  { page: "review", label: "確認が要る文書" },
];

export default function App() {
  const startup = useRequest("startup", loadStartupStatus);
  const [history, setHistory] = useState<View[]>([{ page: "status" }]);
  const view = history[history.length - 1];
  const repository = startup.status === "success" ? startup.data : undefined;

  useEffect(() => {
    window.scrollTo(0, 0);
  }, [view]);

  function openDocument(path: string) {
    if (view.page === "document" && view.path === path) return;
    setHistory((previous) => [...previous, { page: "document", path }]);
  }

  function goBack() {
    setHistory((previous) => previous.slice(0, -1));
  }

  return (
    <>
      <header className="top">
        <div className="frame">
          <h1>docs+</h1>
          {repository && (
            <>
              <p className="repo">{repository.status.repo}</p>
              <nav aria-label="画面">
                {tabs.map(({ page, label }) => (
                  <button
                    key={page}
                    type="button"
                    aria-current={view.page === page ? "page" : undefined}
                    onClick={() => setHistory([{ page }])}
                  >
                    {label}
                  </button>
                ))}
              </nav>
            </>
          )}
        </div>
      </header>

      <main className="frame">
        {startup.status === "loading" && (
          <p role="status">リポジトリを開き、origin を確認しています…</p>
        )}
        {startup.status === "error" && (
          <Notice error={"リポジトリを読み込めませんでした。\n" + startup.message} />
        )}
        {repository && (
          <>
            {view.page !== "search" && <Freshness asOf={repository.asOf} />}
            {view.page === "status" && <StatusView status={repository.status} asOf={repository.asOf} />}
            {/* 文書詳細から戻ってきたときも、直前の検索結果を表示する。 */}
            <section aria-label="検索" hidden={view.page !== "search"}>
              <SearchView asOf={repository.asOf} openDocument={openDocument} />
            </section>
            {view.page === "document" && (
              <DocumentView
                key={view.path ?? ""}
                path={view.path}
                openDocument={openDocument}
                back={history.length > 1 ? goBack : undefined}
              />
            )}
            {view.page === "review" && <ReviewView openDocument={openDocument} />}
          </>
        )}
      </main>
    </>
  );
}
