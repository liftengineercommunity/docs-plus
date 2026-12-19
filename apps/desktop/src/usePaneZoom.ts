// ⌘/Ctrl + + / − / 0 で、選んでいるペインを最大化し、さらに拡大する（docs-minus の usePaneZoom を移したもの）。
//
// 段階 0 は 2 ペインの並び。1 で最後に触ったペインを最大化し、2 から先はウェブビュー全体を拡大する
// （もう一方のペインは畳んでいるので、見た目には最大化したペインだけが大きくなる）。
// 拡大は CSS ではなくウェブビューのズームで行うので、CSS の px や余白の比率はそのまま保てる。
// macOS の ⌘ でも、Windows・Linux の Ctrl でも同じ操作になる。
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";

export type Pane = "results" | "doc";

/** 段階ごとの拡大率 */
const SCALES = [1, 1, 1.1, 1.25, 1.5, 1.75, 2];

export const PANE_LABEL: Record<Pane, string> = {
  results: "一覧",
  doc: "文書",
};

const setZoom = (scale: number) =>
  getCurrentWebview()
    .setZoom(scale)
    .catch(() => {});

export function usePaneZoom() {
  const [state, setState] = useState<{ level: number; pane: Pane }>({ level: 0, pane: "doc" });
  const level = useRef(0);
  /** 最後に触ったペイン。最大化するときにこれを選ぶ */
  const active = useRef<Pane>("doc");

  const go = (to: number) => {
    const from = level.current;
    level.current = to;
    const update = () => setState((s) => ({ level: to, pane: from === 0 ? active.current : s.pane }));
    // 並びが変わるときだけ、ペインが伸び縮みする動きを付ける
    if ((from === 0) !== (to === 0)) transition(update);
    else update();
    void setZoom(SCALES[to]);
  };
  const goRef = useRef(go);
  goRef.current = go;

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.altKey) return;
      // JIS 配列では + が ; のキーにあるので、; も拡大として受ける
      const k = e.key;
      const to =
        k === "+" || k === "=" || k === ";" ? level.current + 1 : k === "-" ? level.current - 1 : k === "0" ? 0 : null;
      // 動かせないときは何もしない（既定の動作も止めない）
      if (to === null || to < 0 || to >= SCALES.length || to === level.current) return;
      e.preventDefault();
      goRef.current(to);
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      void setZoom(1);
    };
  }, []);

  return {
    /** 最大化しているペイン。2 ペインの並びのときは null */
    maximized: state.level > 0 ? state.pane : null,
    scale: SCALES[state.level],
    /** ペインに触れた（クリック・フォーカス）ことを伝える */
    activate: (p: Pane) => {
      active.current = p;
    },
    toggleMaximize: (pane: Pane) => {
      if (level.current > 0) {
        goRef.current(0);
      } else {
        active.current = pane;
        goRef.current(1);
      }
    },
    reset: () => goRef.current(0),
  };
}

/** View Transitions が使えるときだけ動きを付ける。使えない環境（古い WebKitGTK 等）・動きを減らす設定ではすぐ切り替える */
function transition(update: () => void) {
  if (!document.startViewTransition || matchMedia("(prefers-reduced-motion: reduce)").matches) {
    update();
    return;
  }
  document.startViewTransition(() => flushSync(update));
}
