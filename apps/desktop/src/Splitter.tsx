// 一覧と文書の境界（git-log の Splitter を、docs-plus の 2 ペインの並びに合わせて移したもの）。
import { useEffect, useRef, useState } from "react";
import type { KeyboardEvent, PointerEvent, RefObject, SyntheticEvent } from "react";

/** ←→ キー 1 回で動かす幅 */
const STEP = 24;

/** ドラッグか ←→ キーで一覧の幅を変え、ダブルクリックで既定の幅に戻す。width が null なら既定の幅 */
export default function Splitter({ container, width, bounds, onDrag, onCommit }: {
  /** ペインを並べている要素。一覧の幅はこの左端から測る */
  container: RefObject<HTMLElement | null>;
  /** 確定した幅。ドラッグ中の幅は onDrag で伝えるだけで、離すまでここには来ない */
  width: number | null;
  /** その時点で取れる幅の範囲 */
  bounds: () => { min: number; max: number };
  /** ドラッグ中、ポインタが動くたび。頻繁に呼ぶので、ペインの中身を描き直さずに幅だけを変える */
  onDrag: (width: number) => void;
  /** ドラッグを終えたとき・キーで動かしたとき・既定の幅に戻したとき。ここで幅を確定して保存する */
  onCommit: (width: number | null) => void;
}) {
  /** ドラッグ中だけ入る。width は最後に onDrag で伝えた幅（まだ動かしていなければ、確定した幅） */
  const drag = useRef<{ pointerId: number; width: number | null } | null>(null);
  // 描いている最中には幅を測れない（初回は要素が無く、幅を戻した直後は前の幅が残る）ので、
  // ウィンドウやペインの大きさが変わるたびに測り直して、aria-valuenow・aria-valuemax を合わせる。
  // useLayoutEffect では、親の ref（container）がまだ付いていない
  const [measured, setMeasured] = useState<number>();
  const [, setContainerWidth] = useState(0);
  useEffect(() => {
    const element = container.current;
    const results = element?.querySelector(".pane-results");
    if (!element || !results) return;
    const observer = new ResizeObserver(() => {
      setMeasured(results.getBoundingClientRect().width);
      setContainerWidth(element.getBoundingClientRect().width);
    });
    observer.observe(element);
    observer.observe(results);
    return () => observer.disconnect();
  }, [container]);

  const clamp = (w: number) => {
    const { min, max } = bounds();
    return Math.round(Math.min(max, Math.max(min, w)));
  };
  // キーでは、いま描かれている一覧の幅から動かす（覚えた幅がウィンドウより広いと、CSS が縮めて描いている）。
  // measured は 1 フレーム遅れて届くので、押した時点で測る
  const rendered = () =>
    container.current?.querySelector(".pane-results")?.getBoundingClientRect().width ?? width ?? bounds().min;

  // ドラッグ中はページ全体の文字選択を止める。WebKit はポインタを捕まえていても、ドラッグした先の文字を選択する
  const setResizing = (on: boolean) => {
    if (on) document.documentElement.dataset.resizing = "";
    else delete document.documentElement.dataset.resizing;
  };
  useEffect(() => () => setResizing(false), []);

  const onPointerDown = (event: PointerEvent<HTMLDivElement>) => {
    // 右クリックはメニューが開いて pointerup が届かず、ドラッグが終わらなくなる
    if (event.button !== 0) return;
    drag.current = { pointerId: event.pointerId, width };
    setResizing(true);
    event.currentTarget.setPointerCapture(event.pointerId);
  };
  const onPointerMove = (event: PointerEvent<HTMLDivElement>) => {
    if (!drag.current || !container.current) return;
    const next = clamp(event.clientX - container.current.getBoundingClientRect().left - container.current.clientLeft);
    drag.current.width = next;
    onDrag(next);
  };
  // pointerup のあとには lostpointercapture も届くので、2 回目は何もしない
  const endDrag = (event: SyntheticEvent<HTMLDivElement>) => {
    if (!drag.current) return;
    const { pointerId, width: next } = drag.current;
    drag.current = null;
    setResizing(false);
    // メニューが開いて終わるときは、捕まえたままだと次のクリックを境界が取ってしまう
    if (event.currentTarget.hasPointerCapture(pointerId)) event.currentTarget.releasePointerCapture(pointerId);
    onCommit(next);
  };
  const onKeyDown = (event: KeyboardEvent) => {
    const delta = event.key === "ArrowRight" ? STEP : event.key === "ArrowLeft" ? -STEP : 0;
    if (!delta) return;
    event.preventDefault();
    onCommit(clamp(rendered() + delta));
  };

  const { min, max } = bounds();
  return (
    <div
      className="splitter"
      role="separator"
      aria-orientation="vertical"
      aria-label="一覧の幅"
      aria-valuemin={min}
      aria-valuemax={max}
      aria-valuenow={Math.round(measured ?? width ?? min)}
      tabIndex={0}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={endDrag}
      onPointerCancel={endDrag}
      onLostPointerCapture={endDrag}
      // macOS の Ctrl + クリックは、左ボタンのままメニューを開く
      onContextMenu={endDrag}
      onDoubleClick={() => onCommit(null)}
      onKeyDown={onKeyDown}
    />
  );
}
