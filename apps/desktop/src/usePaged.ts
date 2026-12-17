import { useCallback, useEffect, useRef, useState } from "react";
import type { Page } from "./api";
import { errorMessage } from "./useRequest";

export type PagedState =
  | { status: "idle" }
  | { status: "loading" }
  | { status: "error"; message: string }
  | {
      status: "success";
      page: Page;
      /** 続きを読み込んでいる最中か */
      loadingMore: boolean;
      /** 続きの読み込みに失敗したときの理由 */
      moreError?: string;
    };

/**
 * 条件（input）の最初のページを読み、loadMore で続きを足していく。
 * input が null なら何も読まない。input が変わったら最初から読み直し、古い応答は捨てる。
 */
export function usePaged<Input>(
  input: Input | null,
  load: (input: Input, offset: number) => Promise<Page>,
): { state: PagedState; loadMore: () => void } {
  const [state, setState] = useState<PagedState>({ status: "idle" });
  const seq = useRef(0);

  useEffect(() => {
    const current = ++seq.current;
    if (input === null) {
      setState({ status: "idle" });
      return;
    }
    setState({ status: "loading" });
    load(input, 0).then(
      (page) => { if (current === seq.current) setState({ status: "success", page, loadingMore: false }); },
      (error: unknown) => {
        if (current === seq.current) setState({ status: "error", message: errorMessage(error) });
      },
    );
  }, [input, load]);

  const loadMore = useCallback(() => {
    if (input === null || state.status !== "success" || state.loadingMore) return;
    const offset = state.page.nextOffset;
    if (offset === null) return;
    const current = seq.current;
    setState({ ...state, loadingMore: true, moreError: undefined });
    load(input, offset).then(
      (next) => {
        if (current !== seq.current) return;
        setState((previous) => {
          if (previous.status !== "success") return previous;
          // 読み込む間に索引が変わって前のページと重なっても、同じ文書は二度出さない
          const shown = new Set(previous.page.items.map((item) => item.path));
          return {
            status: "success",
            loadingMore: false,
            page: {
              items: [...previous.page.items, ...next.items.filter((item) => !shown.has(item.path))],
              // 別枠は最初のページのものを残す
              alsoOpened: previous.page.alsoOpened,
              hasMore: next.hasMore,
              nextOffset: next.nextOffset,
            },
          };
        });
      },
      (error: unknown) => {
        if (current !== seq.current) return;
        setState((previous) => previous.status === "success"
          ? { ...previous, loadingMore: false, moreError: errorMessage(error) }
          : previous);
      },
    );
  }, [input, load, state]);

  return { state, loadMore };
}
