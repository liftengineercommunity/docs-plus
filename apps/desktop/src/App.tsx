import { loadStartupStatus } from "./api";
import { Freshness, Notice } from "./presentation";
import StatusView from "./StatusView";
import { useRequest } from "./useRequest";
import "./App.css";

export default function App() {
  const startup = useRequest("startup", loadStartupStatus);
  const repository = startup.status === "success" ? startup.data : undefined;

  return (
    <>
      <header className="top">
        <div className="frame">
          <h1>docs+</h1>
          {repository && <p className="repo">{repository.status.repo}</p>}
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
            <Freshness asOf={repository.asOf} />
            <StatusView status={repository.status} asOf={repository.asOf} />
          </>
        )}
      </main>
    </>
  );
}
