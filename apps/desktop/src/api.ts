import { invoke } from "@tauri-apps/api/core";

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
  docs: { total: number };
  origin_ahead: { commits: number; doc_commits: number; local_only_commits: number } | null;
  my_branches: {
    local_only: number;
    pushed: number;
    merged_on_origin: number;
    synced: number;
  };
}

export function loadStatus() {
  return invoke<[Status, AsOf]>("status");
}
