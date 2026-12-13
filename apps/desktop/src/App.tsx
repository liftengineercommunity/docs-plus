import { loadStatus } from "./api";
import { Notice } from "./presentation";
import { useRequest } from "./useRequest";
import "./App.css";

export default function App() {
  const status = useRequest("startup", loadStatus);

  return (
    <main>
      <h1>docs+</h1>
      {status.status === "loading" && <p role="status">リポジトリを開いています…</p>}
      {status.status === "error" && <Notice error={status.message} />}
      {status.status === "success" && <pre>{JSON.stringify(status.data, null, 2)}</pre>}
    </main>
  );
}
