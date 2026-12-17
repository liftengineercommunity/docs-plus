import { invoke } from "@tauri-apps/api/core";

export type OpenDocument = (path: string) => void;

export interface AsOf {
  commit: string | null;
  ref: string | null;
  fetched_at: string | null;
  fetch_status: "ok" | "failed" | "not_yet";
  fetch_error: string | null;
}

export interface Status {
  repo: string;
  docs_dir: string;
  public_branch: string;
  docs: { total: number; with_issues: number; archived: number };
  open_conflicts: Conflict[];
  origin_ahead: { commits: number; doc_commits: number; local_only_commits: number } | null;
  my_branches: {
    local_only: number;
    pushed: number;
    merged_on_origin: number;
    synced: number;
  };
}

/** 未解決の食い違い。判断は各自の AI クライアントで行い、画面では見るだけ */
export interface Conflict {
  id: number;
  /** 新しく書こうとした側 */
  path_new: string;
  /** 既存の側 */
  path_old: string;
  description: string;
  /** 保留なら "defer"。判断待ちなら null */
  decision: string | null;
  created_at_ms: number;
}

interface DocSummary {
  path: string;
  title: string;
  tags: string[];
  summary: string;
  updated_at?: number;
}

interface SearchHit extends DocSummary {
  excerpt?: { text: string; hit: boolean }[];
}

export interface SearchResult {
  hits: SearchHit[];
  has_more: boolean;
}

export interface DocRef {
  path: string;
  title: string | null;
}

export interface DocDetail extends DocSummary {
  body: string;
  related: DocRef[];
  backlinks: DocRef[];
}

export interface GetResult {
  docs: DocDetail[];
  missing?: string[];
  not_fetched?: string[];
}

export interface ReviewDocument {
  path: string;
  title: string;
  changed_paths: string[];
}

let startupStatus: Promise<Repository> | undefined;

export function loadStartupStatus() {
  // React StrictMode で起動時の effect が再実行されても fetch は一度だけ行う。
  startupStatus ??= invoke<[Status, AsOf]>("status")
    .then(([status, asOf]) => ({ status, asOf }));
  return startupStatus;
}

export interface Repository {
  status: Status;
  asOf: AsOf;
}

/** ウィンドウに戻ったときの読み直し（毎回は fetch しない） */
export async function refreshStatus(): Promise<Repository> {
  const [status, asOf] = await invoke<[Status, AsOf]>("refresh_status");
  return { status, asOf };
}

export async function searchDocuments({ query }: { query: string }) {
  const [result, asOf] = await invoke<[SearchResult, AsOf]>("search", { query });
  return { result, asOf };
}

export function loadDocument(path: string) {
  return invoke<GetResult>("get_document", { path });
}

export function loadReviewDocuments() {
  return invoke<ReviewDocument[]>("review_documents");
}
