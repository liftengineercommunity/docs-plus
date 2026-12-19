import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties, PointerEvent, ReactNode, Ref } from "react";
import type { DockLayout, DockSide } from "./WorkspacePreferences";
import type { Pane } from "./usePaneZoom";

const directions = [
  ["left", "左に配置"],
  ["right", "右に配置"],
  ["top", "上に配置"],
  ["bottom", "下に配置"],
] as const;
const opposite: Record<DockSide, DockSide> = {
  left: "right", right: "left", top: "bottom", bottom: "top",
};

function clamp(value: number, min = 0, max = 1) {
  return Math.min(max, Math.max(min, value));
}

/** ドラッグ先のペインの辺に合わせて、挿入する方向を求める。 */
function dropTarget(bounds: DOMRect, x: number, y: number, narrow: boolean): DockSide | undefined {
  // ペイン間の境界でもドロップできるように、数 px の余裕を取る。
  const margin = 8;
  if (x < bounds.left - margin || x > bounds.right + margin
    || y < bounds.top - margin || y > bounds.bottom + margin) return;
  const horizontal = clamp((x - bounds.left) / Math.max(1, bounds.width));
  const vertical = clamp((y - bounds.top) / Math.max(1, bounds.height));
  if (!narrow && Math.min(horizontal, 1 - horizontal) < Math.min(vertical, 1 - vertical)) {
    return horizontal < 0.5 ? "left" : "right";
  }
  return vertical < 0.5 ? "top" : "bottom";
}

interface DragStart {
  pane: Pane;
  x: number;
  y: number;
  moved: boolean;
}

interface DragPreview {
  pane: Pane;
  target: DockSide;
}

interface Props {
  layout: DockLayout;
  onLayoutChange: (layout: DockLayout) => void;
  maximized: Pane | null;
  onActivate: (pane: Pane) => void;
  onToggleMaximize: (pane: Pane) => void;
  listTitle: string;
  listContent: ReactNode;
  documentContent: ReactNode;
  documentRef: Ref<HTMLDivElement>;
}

/** ペインは同じ親の中で配置を変える。検索・文書の状態やスクロールを保持できる。 */
export default function DockWorkspace({
  layout, onLayoutChange, maximized, onActivate, onToggleMaximize,
  listTitle, listContent, documentContent, documentRef,
}: Props) {
  const workspace = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [menu, setMenu] = useState<Pane | null>(null);
  const [menuPosition, setMenuPosition] = useState({ above: false, height: 180 });
  const [preview, setPreview] = useState<DragPreview>();
  const drag = useRef<DragStart | undefined>(undefined);
  const [splitPreview, setSplitPreview] = useState<number>();
  const resizing = useRef(false);

  useLayoutEffect(() => {
    const element = workspace.current;
    if (!element) return;
    const measure = () => {
      if (element.clientWidth > 0) setWidth(element.clientWidth);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    if (!menu) return;
    function closeOutside(event: globalThis.PointerEvent) {
      const target = event.target;
      if (target instanceof Element && !target.closest(".dock-menu-container")) setMenu(null);
    }
    function closeOnEscape(event: KeyboardEvent) {
      if (event.key === "Escape") setMenu(null);
    }
    document.addEventListener("pointerdown", closeOutside);
    document.addEventListener("keydown", closeOnEscape);
    return () => {
      document.removeEventListener("pointerdown", closeOutside);
      document.removeEventListener("keydown", closeOnEscape);
    };
  }, [menu]);

  // 狭い画面で横に並べると本文が読めないため、その間だけ縦並びにする。
  const narrow = width > 0 && width < 520;
  const side = narrow
    ? layout.side === "left" ? "top" : layout.side === "right" ? "bottom" : layout.side
    : layout.side;
  const horizontal = side === "left" || side === "right";
  const docked = maximized ?? "both";

  function place(pane: Pane, target: DockSide) {
    if (maximized) onToggleMaximize(maximized);
    const nextSide = pane === "results" ? target : opposite[target];
    setMenu(null);
    if (nextSide !== layout.side) onLayoutChange({ ...layout, side: nextSide });
  }

  function beginDrag(pane: Pane, event: PointerEvent<HTMLElement>) {
    if (maximized || event.button !== 0 || (event.target instanceof Element && event.target.closest("button"))) return;
    drag.current = { pane, x: event.clientX, y: event.clientY, moved: false };
    event.currentTarget.setPointerCapture(event.pointerId);
    setMenu(null);
  }

  function dragPosition(start: DragStart, event: PointerEvent<HTMLElement>): DragPreview | undefined {
    if (!start.moved && Math.hypot(event.clientX - start.x, event.clientY - start.y) < 6) return;
    start.moved = true;
    const other = start.pane === "results" ? "doc" : "results";
    const bounds = workspace.current?.querySelector('[data-pane="' + other + '"]')?.getBoundingClientRect();
    if (!bounds) return;
    const target = dropTarget(bounds, event.clientX, event.clientY, narrow);
    if (target) return { pane: start.pane, target };
  }

  function moveDrag(event: PointerEvent<HTMLElement>) {
    if (drag.current) setPreview(dragPosition(drag.current, event));
  }

  function finishDrag(event: PointerEvent<HTMLElement>) {
    const start = drag.current;
    const result = start && dragPosition(start, event);
    drag.current = undefined;
    setPreview(undefined);
    if (result) place(result.pane, result.target);
  }

  function cancelDrag() {
    drag.current = undefined;
    setPreview(undefined);
  }

  function splitAt(event: PointerEvent<HTMLButtonElement>) {
    const bounds = workspace.current?.getBoundingClientRect();
    if (!bounds) return layout.split;
    const fraction = horizontal
      ? (event.clientX - bounds.left) / Math.max(1, bounds.width)
      : (event.clientY - bounds.top) / Math.max(1, bounds.height);
    return clamp(side === "right" || side === "bottom" ? 1 - fraction : fraction, 0.25, 0.75);
  }

  function toggleMenu(pane: Pane, button: HTMLButtonElement) {
    if (menu === pane) {
      setMenu(null);
      return;
    }
    const bounds = workspace.current?.getBoundingClientRect();
    if (bounds) {
      const trigger = button.getBoundingClientRect();
      const below = bounds.bottom - trigger.bottom - 4;
      const above = trigger.top - bounds.top - 4;
      const opensAbove = below < 160 && above > below;
      setMenuPosition({ above: opensAbove, height: Math.max(40, opensAbove ? above : below) });
    }
    setMenu(pane);
  }

  function pane(key: Pane, title: string, content: ReactNode, bodyRef?: Ref<HTMLDivElement>) {
    return (
      <section key={key} className={"dock-panel pane-" + key} aria-label={title}
        data-pane={key} data-menu={menu === key ? "" : undefined}
        hidden={Boolean(maximized && maximized !== key)}
        onPointerDown={() => onActivate(key)} onFocus={() => onActivate(key)}>
        <header className="dock-titlebar" onPointerDown={(event) => beginDrag(key, event)}
          onPointerMove={moveDrag} onPointerUp={finishDrag} onPointerCancel={cancelDrag}
          onLostPointerCapture={cancelDrag}>
          <span className="dock-title">{title}</span>
          <button type="button" className="dock-title-button" aria-label={maximized ? title + "の拡大を解除" : title + "を最大化"}
            title={maximized ? "拡大を解除" : "最大化"} onClick={() => onToggleMaximize(key)}>
            {maximized ? "❐" : "□"}
          </button>
          <div className="dock-menu-container">
            <button type="button" className="dock-title-button" aria-label={title + "の配置"}
              aria-expanded={menu === key} title="配置を変更"
              onClick={(event) => toggleMenu(key, event.currentTarget)}>⋯</button>
            {menu === key && (
              <div className="dock-menu" data-above={menuPosition.above ? "" : undefined}
                style={{ maxHeight: menuPosition.height }}>
                {directions.map(([target, label]) => (
                  <button key={target} type="button" onClick={() => place(key, target)}>{label}</button>
                ))}
              </div>
            )}
          </div>
        </header>
        <div className="dock-content" ref={bodyRef}>{content}</div>
      </section>
    );
  }

  return (
    <div className="dock-workspace" ref={workspace} data-side={side} data-docked={docked}
      data-max={maximized ?? undefined} style={{ "--dock-split": (splitPreview ?? layout.split) * 100 + "%" } as CSSProperties}>
      {pane("results", listTitle, listContent)}
      {docked === "both" && (
        <button type="button" className="dock-divider" aria-label="一覧と文書の幅を調整"
          title="ドラッグまたは矢印キーでペインの幅を調整"
          onPointerDown={(event) => {
            resizing.current = true;
            event.currentTarget.setPointerCapture(event.pointerId);
          }}
          onPointerMove={(event) => {
            if (resizing.current) setSplitPreview(splitAt(event));
          }}
          onPointerUp={(event) => {
            if (!resizing.current) return;
            resizing.current = false;
            setSplitPreview(undefined);
            onLayoutChange({ ...layout, split: splitAt(event) });
          }}
          onPointerCancel={() => { resizing.current = false; setSplitPreview(undefined); }}
          onLostPointerCapture={() => { resizing.current = false; setSplitPreview(undefined); }}
          onKeyDown={(event) => {
            const decrement = event.key === "ArrowLeft" || event.key === "ArrowUp";
            if (!decrement && event.key !== "ArrowRight" && event.key !== "ArrowDown") return;
            event.preventDefault();
            const direction = side === "right" || side === "bottom" ? -1 : 1;
            onLayoutChange({ ...layout, split: clamp(layout.split + (decrement ? -0.05 : 0.05) * direction, 0.25, 0.75) });
          }} />
      )}
      {pane("doc", "文書", documentContent, documentRef)}
      {preview && (
        <div className="dock-insertion" data-side={preview.target} aria-hidden="true"
          style={{ "--insertion-share": (preview.pane === "results" ? layout.split : 1 - layout.split) * 100 + "%" } as CSSProperties}>
          {directions.find(([target]) => target === preview.target)?.[1]}
        </div>
      )}
    </div>
  );
}
