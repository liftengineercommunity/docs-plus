import { useState } from "react";
import { loadStartupStatus } from "./api";
import { Freshness, Notice } from "./presentation";
import SearchView from "./SearchView";
import StatusView from "./StatusView";
import { useRequest } from "./useRequest";
import "./App.css";

export default function App() {
  const [showSearch, setShowSearch] = useState(false);
  const startup = useRequest("startup", loadStartupStatus);
  const repository = startup.status === "success" ? startup.data : undefined;

  return (
    <>
      <header className="top">
        <div className="frame">
          <h1>docs+</h1>
          {repository && (
            <>
              <p className="repo">{repository.status.repo}</p>
              <nav aria-label="画面">
                <button type="button" aria-current={!showSearch ? "page" : undefined}
                  onClick={() => setShowSearch(false)}>状態</button>
                <button type="button" aria-current={showSearch ? "page" : undefined}
                  onClick={() => setShowSearch(true)}>検索</button>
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
            {!showSearch && (
              <>
                <Freshness asOf={repository.asOf} />
                <StatusView status={repository.status} asOf={repository.asOf} />
              </>
            )}
            <section aria-label="検索" hidden={!showSearch}>
              <SearchView asOf={repository.asOf} />
            </section>
          </>
        )}
      </main>
    </>
  );
}
