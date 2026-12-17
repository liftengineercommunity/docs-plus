import { invoke } from "@tauri-apps/api/core";

/** 文書を右のペインで開く。検索結果から開いたなら、その検索語を渡す（検索語と結びつけて記録する） */
export type OpenDocument = (path: string, fromQuery?: string) => void;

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
  docs: {
    total: number;
    with_issues: number;
    archived: number;
    /** .docsplusignore で外した文書の数 */
    ignored: number;
    /** frontmatter が読めないなどで索引に入れられなかった文書の数 */
    skipped: number;
  };
  open_conflicts: Conflict[];
  origin_ahead: { commits: number; doc_commits: number; local_only_commits: number } | null;
  my_branches: {
    local_only: number;
    pushed: number;
    merged_on_origin: number;
    synced: number;
    branches: BranchInfo[];
  };
}

/** 自分のブランチ（docs+ が書き込んだもの）1 本の状態 */
export interface BranchInfo {
  branch: string;
  stage: "local_only" | "pushed" | "merged_on_origin" | "synced";
  /** PR を作る・開くための GitHub の URL（push 済みでまだマージされていないときだけ） */
  pr_url: string | null;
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

export interface DocSummary {
  path: string;
  title: string;
  tags: string[];
  summary: string;
  updated_at?: number;
  /** status: archived の文書か（archived のときだけ来る） */
  archived?: boolean;
  /** frontmatter などに問題があるか（あるときだけ来る。中身は文書の issues） */
  has_issues?: boolean;
}

/** 順位に使った行動の値（既定の順位で、記録を使ったときだけ来る） */
export interface HitSignals {
  /** 今回の検索語をすべて含む過去の検索から、この文書を開いた人日 */
  query_opens: number;
  /** 直近 30 日にこの文書を開いた人日 */
  reads_30d: number;
}

/** 別枠: AND では当たらないが、同じ検索語で 2 人日以上開かれた文書 */
export interface AlsoOpened {
  path: string;
  title: string;
  summary: string;
  query_opens: number;
}

export interface SearchHit extends DocSummary {
  signals?: HitSignals;
  excerpt?: { text: string; hit: boolean }[];
}

export interface SearchResult {
  hits: SearchHit[];
  has_more: boolean;
  /** 続きの位置。30 件に達したら、続きがあっても null */
  next_offset: number | null;
  /** 別枠（最初のページだけ。無ければ来ない） */
  also_opened?: AlsoOpened[];
}

interface ListResult {
  docs: DocSummary[];
  has_more: boolean;
  next_offset: number | null;
}

/** 画面の絞り込み。タグは 1 つだけ選べる */
export interface Filters {
  tag: string;
  folder: string;
  include_archived: boolean;
}

export const NO_FILTERS: Filters = { tag: "", folder: "", include_archived: false };

/** 検索語が空のときの一覧の並べ方 */
export type Sort = "newest" | "path";

export interface Facets {
  /** count は archived でない文書の数、archived は archived の文書の数 */
  tags: { name: string; count: number; archived: number }[];
  folders: string[];
}

/** 結果の 1 ページ。検索結果も一覧も、この形にそろえて左のペインに出す */
export interface Page {
  items: SearchHit[];
  /** 検索の最初のページの別枠。一覧と続きのページでは空 */
  alsoOpened: AlsoOpened[];
  hasMore: boolean;
  nextOffset: number | null;
}

function screenFilters(filters: Filters) {
  return {
    tag: filters.tag || null,
    folder: filters.folder || null,
    include_archived: filters.include_archived,
  };
}

export interface DocRef {
  path: string;
  title: string | null;
}

export interface DocDetail extends DocSummary {
  body: string;
  /** 出典の URL（あるときだけ来る） */
  sources?: string[];
  /** この文書の問題（あるときだけ来る。audit で直す） */
  issues?: string[];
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

export interface StarredDoc {
  path: string;
  /** 付けた時刻（ISO 8601） */
  starred_at: string;
  /** 公開ブランチから消えた文書なら null */
  doc: DocSummary | null;
}

export function loadStars() {
  return invoke<StarredDoc[]>("stars");
}

/** スターを付ける・外す。操作のあとの一覧を返す */
export function setDocumentStar(path: string, starred: boolean) {
  return invoke<StarredDoc[]>("set_document_star", { path, starred });
}

export interface AuditFinding {
  /** 対象の文書。タグの表記ゆれのように文書をまたぐものは空 */
  path: string;
  kind: "issue" | "skipped" | "related" | "link" | "tag_variant";
  message: string;
}

export interface AuditReport {
  /** 調べたコミット */
  commit: string | null;
  doc_count: number;
  findings: AuditFinding[];
}

/** ローカルの公開ブランチの文書を監査する（MCP の audit と同じ） */
export function auditDocuments() {
  return invoke<AuditReport>("audit_documents");
}

export interface SyncPreview {
  /** 事前チェック（sync の dry_run）を通ったときの結果 */
  check: {
    /** up_to_date（取り込み待ちなし）/ dry_run（取り込める） */
    status: "up_to_date" | "dry_run";
    from: string | null;
    to: string;
    /** fetch（チェックアウトしていない）/ merge_ff_only（チェックアウトしている） */
    method: "fetch" | "merge_ff_only";
    commits: number;
    doc_commits: number;
    local_only_commits: number;
  } | null;
  /** 取り込めないときの理由と復旧手順 */
  blocked: string | null;
  /** origin 側で変わった文書。手元に無い文書は title が null。deleted は origin で消された文書 */
  incoming: { path: string; title: string | null; deleted: boolean }[];
}

/** 取り込み待ちの文書と事前チェック。取り込みの操作はしない（fetch はする） */
export function previewSync() {
  return invoke<SyncPreview>("preview_sync");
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

export async function searchDocuments(
  { query, filters }: { query: string; filters: Filters },
  offset: number,
): Promise<Page> {
  const [result] = await invoke<[SearchResult, AsOf]>("search", {
    query, filters: screenFilters(filters), offset,
  });
  return {
    items: result.hits,
    alsoOpened: result.also_opened ?? [],
    hasMore: result.has_more,
    nextOffset: result.next_offset,
  };
}

export async function listDocuments(
  { filters, sort }: { filters: Filters; sort: Sort },
  offset: number,
): Promise<Page> {
  const [result] = await invoke<[ListResult, AsOf]>("list_documents", {
    filters: screenFilters(filters), sort, offset,
  });
  return { items: result.docs, alsoOpened: [], hasMore: result.has_more, nextOffset: result.next_offset };
}

export function loadFacets() {
  return invoke<Facets>("search_facets");
}

/** 文書を読む。開いた文書は閲覧として記録され、fromQuery があればその検索語と結びつく */
export function loadDocument({ path, fromQuery }: { path: string; fromQuery?: string }) {
  return invoke<GetResult>("get_document", { path, fromQuery: fromQuery ?? null });
}

export function loadReviewDocuments() {
  return invoke<ReviewDocument[]>("review_documents");
}
