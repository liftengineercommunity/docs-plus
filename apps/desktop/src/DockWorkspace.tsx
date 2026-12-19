import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { CSSProperties, PointerEvent, ReactNode, Ref } from "react";
import type { DockLayout, DockSide, FloatPosition } from "./WorkspacePreferences";
import type { Pane } from "./usePaneZoom";

type Placement = DockSide | "floating";
type Size = { width: number; height: number };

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

function floatingSize(size: Size): Size {
  return {
    width: Math.max(0, Math.min(size.width - 8, Math.max(260, size.width * 0.65), 620)),
    height: Math.max(0, Math.min(size.height - 8, Math.max(190, size.height * 0.8), 620)),
  };
}

function floatingStyle(position: FloatPosition, size: Size): CSSProperties {
  const dimensions = floatingSize(size);
  return {
    ...dimensions,
    left: position.x * Math.max(0, size.width - dimensions.width),
    top: position.y * Math.max(0, size.height - dimensions.height),
  };
}

function dropTarget(bounds: DOMRect, x: number, y: number): Placement {
  const horizontal = (x - bounds.left) / Math.max(1, bounds.width);
  const vertical = (y - bounds.top) / Math.max(1, bounds.height);
  if (horizontal < 0.22) return "left";
  if (horizontal > 0.78) return "right";
  if (vertical < 0.22) return "top";
  if (vertical > 0.78) return "bottom";
  return "floating";
}

interface DragStart {
  pane: Pane;
  x: number;
  y: number;
  initial?: FloatPosition;
}

interface DragPreview {
  pane: Pane;
  target: Placement;
  position?: FloatPosition;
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
  const [size, setSize] = useState<Size>({ width: 0, height: 0 });
  const [front, setFront] = useState<Pane>("doc");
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
      const width = element.clientWidth;
      const height = element.clientHeight;
      if (width && height) setSize({ width, height });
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
  const side = size.width > 0 && size.width < 520
    ? layout.side === "left" ? "top" : layout.side === "right" ? "bottom" : layout.side
    : layout.side;
  const horizontal = side === "left" || side === "right";
  const resultFloating = Boolean(layout.floating.results);
  const docFloating = Boolean(layout.floating.doc);
  const docked = maximized ?? (resultFloating && docFloating ? "none"
    : resultFloating ? "doc" : docFloating ? "results" : "both");

  function place(pane: Pane, target: Placement, position?: FloatPosition) {
    if (maximized) onToggleMaximize(maximized);
    const floating = { ...layout.floating };
    let nextSide = layout.side;
    if (target === "floating") {
      floating[pane] = position ?? { x: pane === "doc" ? 0.9 : 0.1, y: pane === "doc" ? 0.2 : 0.1 };
      setFront(pane);
    } else {
      delete floating[pane];
      nextSide = pane === "results" ? target : opposite[target];
    }
    setMenu(null);
    onLayoutChange({ ...layout, side: nextSide, floating });
  }

  function beginDrag(pane: Pane, event: PointerEvent<HTMLElement>) {
    if (maximized || event.button !== 0 || (event.target instanceof Element && event.target.closest("button"))) return;
    drag.current = { pane, x: event.clientX, y: event.clientY, initial: layout.floating[pane] };
    event.currentTarget.setPointerCapture(event.pointerId);
    setMenu(null);
  }

  function dragPosition(start: DragStart, event: PointerEvent<HTMLElement>): DragPreview | undefined {
    const element = workspace.current;
    const dx = event.clientX - start.x;
    const dy = event.clientY - start.y;
    if (!element || (!preview && Math.hypot(dx, dy) < 6)) return;
    const bounds = element.getBoundingClientRect();
    const dimensions = floatingSize(size);
    const availableX = Math.max(1, size.width - dimensions.width);
    const availableY = Math.max(1, size.height - dimensions.height);
    const position = start.initial
      ? { x: clamp(start.initial.x + dx / availableX), y: clamp(start.initial.y + dy / availableY) }
      : { x: clamp((event.clientX - bounds.left - dimensions.width / 2) / availableX),
          y: clamp((event.clientY - bounds.top - dimensions.height / 2) / availableY) };
    return { pane: start.pane, target: dropTarget(bounds, event.clientX, event.clientY), position };
  }

  function moveDrag(event: PointerEvent<HTMLElement>) {
    if (drag.current) setPreview(dragPosition(drag.current, event));
  }

  function finishDrag(event: PointerEvent<HTMLElement>) {
    const start = drag.current;
    const result = start && dragPosition(start, event);
    drag.current = undefined;
    setPreview(undefined);
    if (result) place(result.pane, result.target, result.position);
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
    const position = !maximized ? layout.floating[key] : undefined;
    const currentPosition = position && preview?.pane === key ? preview.position ?? position : position;
    const restoreSide = key === "results" ? layout.side : opposite[layout.side];
    return (
      <section key={key} className={"dock-panel pane-" + key} aria-label={title}
        data-pane={key} data-floating={position ? "" : undefined}
        data-front={front === key ? "" : undefined} data-menu={menu === key ? "" : undefined}
        hidden={Boolean(maximized && maximized !== key)}
        style={currentPosition ? floatingStyle(currentPosition, size) : undefined}
        onPointerDown={() => { onActivate(key); setFront(key); }}
        onFocus={() => { onActivate(key); setFront(key); }}>
        <header className="dock-titlebar" onPointerDown={(event) => beginDrag(key, event)}
          onPointerMove={moveDrag} onPointerUp={finishDrag} onPointerCancel={cancelDrag}
          onLostPointerCapture={cancelDrag}>
          <span className="dock-title">{title}</span>
          {position && <span className="dock-floating-label">フローティング</span>}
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
                {position
                  ? <button type="button" onClick={() => place(key, restoreSide)}>ドックに戻す</button>
                  : <button type="button" onClick={() => place(key, "floating")}>フローティング化</button>}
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
        <div className="dock-targets" aria-hidden="true">
          {directions.map(([target, label]) => (
            <span key={target} data-placement={target} data-active={preview.target === target ? "" : undefined}>{label}</span>
          ))}
          <span data-placement="floating" data-active={preview.target === "floating" ? "" : undefined}>
            {layout.floating[preview.pane] ? "移動" : "フローティング化"}
          </span>
        </div>
      )}
    </div>
  );
}
