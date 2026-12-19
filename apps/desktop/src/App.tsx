import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { CSSProperties } from "react";
import {
  NO_FILTERS, listDocuments, loadFacets, loadReviewDocuments, loadStars, loadStartupStatus, refreshStatus,
  searchDocuments, setDocumentStar,
} from "./api";
import type { Facets, Filters, Repository, ReviewDocument, Sort, StarredDoc } from "./api";
import AttentionMenu from "./AttentionMenu";
import AuditView from "./AuditView";
import BranchView from "./BranchView";
import ConflictView from "./ConflictView";
import DocumentView from "./DocumentView";
import ReviewView from "./ReviewView";
import StarView from "./StarView";
import SyncView from "./SyncView";
import SearchView from "./SearchView";
import Splitter from "./Splitter";
import { FetchFailure, Notice, StatusLine } from "./presentation";
import { usePaged } from "./usePaged";
import { PANE_LABEL, usePaneZoom } from "./usePaneZoom";
import { THEMES, useTheme } from "./theme";
import type { Theme } from "./theme";
import { errorMessage } from "./useRequest";
import type { RequestState } from "./useRequest";
import "./App.css";

/** 一覧と文書に最低限残す幅。App.css の .panes の clamp と同じ値 */
const MIN_RESULTS = 288;
const MIN_DOC = 360;
/** 変えた幅を覚えておく localStorage の名前 */
const RESULTS_WIDTH_KEY = "results-width";
const APP_WIDTH_KEY = "app-width";

/** 前に変えた幅。変えていなければ null（CSS の既定の幅） */
function savedWidth(key: string): number | null {
  try {
    const value = Number(localStorage.getItem(key));
    return value > 0 ? value : null;
  } catch {
    return null;
  }
}

function saveWidth(key: string, width: number | null) {
  try {
    if (width === null) localStorage.removeItem(key);
    else localStorage.setItem(key, String(width));
  } catch {
    // 保存できなくても、いま開いている間は変えた幅で表示を続ける
  }
}

/** 左のペインに出すもの: 検索結果か、気にかけることの一覧 */
type ListView = "results" | "conflicts" | "review" | "stars" | "branches" | "audit" | "sync";

export default function App() {
  const [startup, setStartup] = useState<RequestState<Repository>>({ status: "loading" });
  const [refreshError, setRefreshError] = useState<string>();
  const [review, setReview] = useState<RequestState<ReviewDocument[]>>({ status: "idle" });
  const [stars, setStars] = useState<RequestState<StarredDoc[]>>({ status: "idle" });
  const [starError, setStarError] = useState<string>();
  const zoom = usePaneZoom();
  const repository = startup.status === "success" ? startup.data : undefined;
  const loaded = repository !== undefined;

  const [draft, setDraft] = useState("");
  /** 確定した検索語（Enter・検索ボタンで確定したもの）。空なら文書の一覧を出す */
  const [query, setQuery] = useState("");
  const [filters, setFilters] = useState<Filters>(NO_FILTERS);
  const [sort, setSort] = useState<Sort>("newest");
  const [facets, setFacets] = useState<Facets>();
  // 一覧は検索中も読んだまま残し、入力を消したら読み直さずに戻る
  const listingInput = useMemo(() => (loaded ? { filters, sort } : null), [loaded, filters, sort]);
  const searchInput = useMemo(() => (loaded && query ? { query, filters } : null), [loaded, query, filters]);
  const listing = usePaged(listingInput, listDocuments);
  const search = usePaged(searchInput, searchDocuments);
  const [listView, setListView] = useState<ListView>("results");
  /** 右のペインで開いた文書の履歴。末尾が今開いている文書。検索結果から開いたものは検索語を持つ */
  const [docHistory, setDocHistory] = useState<{ path: string; fromQuery?: string }[]>([]);
  const currentDoc = docHistory[docHistory.length - 1] as { path: string; fromQuery?: string } | undefined;
  const docPath = currentDoc?.path;
  const docPane = useRef<HTMLElement>(null);
  const app = useRef<HTMLDivElement>(null);
  const panes = useRef<HTMLDivElement>(null);
  const resultsPane = useRef<HTMLElement>(null);
  /** 確定した一覧の幅。ドラッグ中の幅は入れない（動くたびに、開いている文書まで描き直すことになる） */
  const [resultsWidth, setResultsWidth] = useState(() => savedWidth(RESULTS_WIDTH_KEY));
  /** 確定した、画面の中身の最大幅（中央に置き、残りが左右の余白になる）。ドラッグ中の幅は同じく入れない */
  const [appWidth, setAppWidth] = useState(() => savedWidth(APP_WIDTH_KEY));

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

  const starSeq = useRef(0);
  /** スターの一覧を読む。付け外しの応答も同じ連番で受け、古い応答で新しい一覧を上書きしない */
  const receiveStars = useCallback((request: Promise<StarredDoc[]>, onError: (message: string) => void) => {
    const seq = ++starSeq.current;
    request.then(
      (data) => {
        if (seq !== starSeq.current) return;
        setStars({ status: "success", data });
        setStarError(undefined);
      },
      (error: unknown) => { if (seq === starSeq.current) onError(errorMessage(error)); },
    );
  }, []);

  const loadStarList = useCallback(() => {
    receiveStars(loadStars(), (message) => {
      setStars((previous) => (previous.status === "success" ? previous : { status: "error", message }));
    });
  }, [receiveStars]);

  const setStar = useCallback((path: string, starred: boolean) => {
    receiveStars(setDocumentStar(path, starred), (message) => {
      setStarError((starred ? "スターを付けられませんでした。\n" : "スターを外せませんでした。\n") + message);
    });
  }, [receiveStars]);

  const loadChoices = useCallback(() => {
    // 選択肢が読めなくても検索はできるので、前の選択肢を残す
    loadFacets().then(setFacets, () => undefined);
  }, []);

  useEffect(() => {
    if (!loaded) return;
    loadReview();
    loadChoices();
    loadStarList();
  }, [loaded, loadReview, loadChoices, loadStarList]);

  /** ヘッダーの状態行と件数を読み直す */
  const reloadStatus = useCallback(() => {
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
  }, []);

  // commit・push・sync はアプリの外で行うので、ウィンドウに戻ったら状態を読み直す
  useEffect(() => {
    if (!loaded) return;
    function refresh() {
      reloadStatus();
      loadReview();
      loadChoices();
      loadStarList();
    }
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [loaded, reloadStatus, loadReview, loadChoices, loadStarList]);

  useEffect(() => {
    docPane.current?.scrollTo(0, 0);
  }, [docPath]);

  function openDocument(path: string, fromQuery?: string) {
    if (path === docPath) {
      // 開いている文書を、別の検索語の結果から選び直したときは、履歴を増やさずに検索語と結びつけ直す
      if (fromQuery && fromQuery !== currentDoc?.fromQuery) {
        setDocHistory((previous) => [...previous.slice(0, -1), { path, fromQuery }]);
      }
      return;
    }
    setDocHistory((previous) => [...previous, { path, fromQuery }]);
  }

  function goBack() {
    // 戻るのは検索から開き直したのではないので、検索語との結びつきは記録し直さない
    setDocHistory((previous) => previous.slice(0, -2).concat(
      previous.length > 1 ? [{ path: previous[previous.length - 2].path }] : [],
    ));
  }

  const conflicts = repository?.status.open_conflicts ?? [];
  /** origin が先にあるコミット数（直近の fetch の時点。分からなければ undefined） */
  const incomingCommits = repository?.status.origin_ahead?.commits;
  const reviewCount = review.status === "success" ? review.data.length : undefined;
  const showResults = () => setListView("results");
  const starCount = stars.status === "success" ? stars.data.length : undefined;
  const starredPaths = useMemo(
    () => new Set(stars.status === "success" ? stars.data.map((star) => star.path) : []),
    [stars],
  );
  const starControl = stars.status === "success"
    ? { starred: (path: string) => starredPaths.has(path), setStar }
    : undefined;

  /** 画面の中身の左右の端。どちらを動かしても、中央に置いたまま両側の余白が同じだけ変わる */
  const appEdge = (side: "left" | "right") => (
    <Splitter
      className={"app-edge is-" + side}
      label={side === "left" ? "画面の中身の幅（左端）" : "画面の中身の幅（右端）"}
      container={app}
      target={panes}
      side={side}
      scale={2}
      width={appWidth}
      bounds={() => ({
        min: MIN_RESULTS + MIN_DOC,
        max: Math.max(MIN_RESULTS + MIN_DOC, app.current?.clientWidth ?? 0),
      })}
      onDrag={(width) => app.current?.style.setProperty("--app-max", width + "px")}
      onCommit={(width) => {
        setAppWidth(width);
        saveWidth(APP_WIDTH_KEY, width);
      }}
    />
  );

  return (
    <div ref={app} className="app"
      style={appWidth === null ? undefined : { "--app-max": appWidth + "px" } as CSSProperties}>
      <header className="app-header">
        <h1>
          docs+
          {repository && <span className="app-sub">{repository.status.repo}</span>}
        </h1>
        {repository && (
          <>
            <StatusLine status={repository.status} asOf={repository.asOf} />
            <div className="header-controls">
              <ThemeSelect />
              <AttentionMenu
                current={listView}
                onSelect={setListView}
                items={[
                  { view: "results", label: query ? "検索結果" : "文書の一覧" },
                  {
                    view: "conflicts", label: "要判断", count: conflicts.length,
                    ...(conflicts.length > 0 && { tone: "urgent", badge: "要判断" }),
                  },
                  {
                    view: "review", label: "確認が要る文書",
                    count: reviewCount ?? (review.status === "error" ? "!" : "…"),
                    ...(reviewCount && { tone: "some", badge: "要確認" }),
                  },
                  { view: "stars", label: "☆ スター", count: starCount ?? (stars.status === "error" ? "!" : "…") },
                  { view: "branches", label: "自分のブランチ", count: repository.status.my_branches.branches.length },
                  { view: "audit", label: "監査" },
                  {
                    view: "sync", label: "取り込み", count: incomingCommits ?? "?",
                    ...(incomingCommits && { tone: "some", badge: "取り込み" }),
                  },
                ]}
              />
            </div>
            {zoom.maximized && (
              <p className="zoom-status" role="status">
                {PANE_LABEL[zoom.maximized]}を最大化
                {zoom.scale !== 1 && <> ・ {Math.round(zoom.scale * 100)}%</>}
                <button type="button" className="zoom-reset" onClick={zoom.reset}>元に戻す（⌘/Ctrl + 0）</button>
              </p>
            )}
          </>
        )}
      </header>

      {repository && <FetchFailure asOf={repository.asOf} />}
      {starError && (
        <div className="banner">
          <Notice error={starError} />
        </div>
      )}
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
            onChange={(event) => {
              const text = event.currentTarget.value;
              setDraft(text);
              // 入力を消したら、検索し直さずに文書の一覧へ戻る
              if (!text.trim()) setQuery("");
            }}
          />
          <button type="submit" disabled={!repository || !draft.trim()}>検索</button>
        </div>
        <div className="filter-row">
          <label>
            タグ
            <select value={filters.tag} disabled={!repository}
              onChange={(event) => setFilters({ ...filters, tag: event.currentTarget.value })}>
              <option value="">すべて</option>
              {facets?.tags.map((tag) => {
                // 「archived も含める」の有無とそろえる（フォルダの絞り込みは件数に入れない）
                const count = tag.count + (filters.include_archived ? tag.archived : 0);
                return <option key={tag.name} value={tag.name}>{tag.name}（{count}）</option>;
              })}
            </select>
          </label>
          <label>
            フォルダ
            <select value={filters.folder} disabled={!repository}
              onChange={(event) => setFilters({ ...filters, folder: event.currentTarget.value })}>
              <option value="">すべて</option>
              {facets?.folders.map((folder) => <option key={folder} value={folder}>{folder}</option>)}
            </select>
          </label>
          {!query && (
            <label>
              並び順
              <select value={sort} disabled={!repository}
                onChange={(event) => setSort(event.currentTarget.value as Sort)}>
                <option value="newest">新しい順</option>
                <option value="path">パス順</option>
              </select>
            </label>
          )}
          <label>
            <input type="checkbox" checked={filters.include_archived} disabled={!repository}
              onChange={(event) => setFilters({ ...filters, include_archived: event.currentTarget.checked })} />
            archived も含める
          </label>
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
        <div ref={panes} className="panes" data-max={zoom.maximized ?? undefined}
          style={resultsWidth === null ? undefined : { "--results-w": resultsWidth + "px" } as CSSProperties}>
          {appEdge("left")}
          <section
            ref={resultsPane}
            className="pane pane-results"
            aria-label="一覧"
            onPointerDown={() => zoom.activate("results")}
            onFocus={() => zoom.activate("results")}
          >
            {/* 一覧から戻ってきたときも、直前の検索結果を表示する。 */}
            <div hidden={listView !== "results"}>
              {query ? (
                <SearchView mode="search" query={query} state={search.state} loadMore={search.loadMore}
                  selectedPath={docPath} openDocument={openDocument} />
              ) : (
                <SearchView mode="listing" state={listing.state} loadMore={listing.loadMore}
                  selectedPath={docPath} openDocument={openDocument} />
              )}
            </div>
            {listView === "conflicts" && (
              <ConflictView
                conflicts={conflicts}
                openDocument={openDocument}
                selectedPath={docPath}
                back={showResults}
              />
            )}
            {listView === "sync" && (
              <SyncView openDocument={openDocument} selectedPath={docPath} back={showResults}
                onChecked={() => { reloadStatus(); loadReview(); }} />
            )}
            {listView === "audit" && (
              <AuditView openDocument={openDocument} selectedPath={docPath} back={showResults} />
            )}
            {listView === "branches" && (
              <BranchView branches={repository.status.my_branches.branches} back={showResults} />
            )}
            {listView === "stars" && (
              <StarView stars={stars} openDocument={openDocument} setStar={setStar}
                selectedPath={docPath} back={showResults} />
            )}
            {listView === "review" && (
              <ReviewView review={review} openDocument={openDocument} selectedPath={docPath} back={showResults} />
            )}
          </section>
          <Splitter
            className="splitter"
            label="一覧の幅"
            container={panes}
            target={resultsPane}
            width={resultsWidth}
            bounds={() => ({
              min: MIN_RESULTS,
              max: Math.max(MIN_RESULTS, (panes.current?.clientWidth ?? 0) - MIN_DOC),
            })}
            onDrag={(width) => panes.current?.style.setProperty("--results-w", width + "px")}
            onCommit={(width) => {
              setResultsWidth(width);
              saveWidth(RESULTS_WIDTH_KEY, width);
            }}
          />
          <section
            className="pane pane-doc"
            aria-label="文書"
            ref={docPane}
            onPointerDown={() => zoom.activate("doc")}
            onFocus={() => zoom.activate("doc")}
          >
            <DocumentView
              key={`${docPath ?? ""}\u0000${currentDoc?.fromQuery ?? ""}`}
              path={docPath}
              fromQuery={currentDoc?.fromQuery}
              openDocument={openDocument}
              back={docHistory.length > 1 ? goBack : undefined}
              star={starControl}
            />
          </section>
          {appEdge("right")}
        </div>
      )}
    </div>
  );
}

/** 配色の選択（システム・ライト・ダーク） */
function ThemeSelect() {
  const [theme, setTheme] = useTheme();
  return (
    <label className="theme-select">
      <span aria-hidden="true">◐</span>
      <select aria-label="配色" value={theme} onChange={(event) => setTheme(event.currentTarget.value as Theme)}>
        {THEMES.map(({ value, label }) => <option key={value} value={value}>{label}</option>)}
      </select>
    </label>
  );
}
