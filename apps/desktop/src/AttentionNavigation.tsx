import { useEffect, useId, useRef, useState } from "react";

export type AttentionView = "conflicts" | "review" | "stars" | "branches" | "audit" | "sync";

export interface AttentionItem {
  view: AttentionView;
  label: string;
  count?: number | "!" | "…" | "?";
  tone?: "urgent" | "some";
}

interface Props {
  items: AttentionItem[];
  activeView: AttentionView | "results";
  onSelect: (view: AttentionView) => void;
}

type Layout = "A" | "B";

function AttentionButton({ item, active, onClick }: {
  item: AttentionItem; active: boolean; onClick: () => void;
}) {
  return (
    <button
      type="button"
      className={"attention-button" + (item.tone ? " is-" + item.tone : "")}
      aria-pressed={active}
      onClick={onClick}
    >
      <span>{item.label}</span>
      {item.count !== undefined && <span className="attention-count">{item.count}</span>}
    </button>
  );
}

export default function AttentionNavigation({ items, activeView, onSelect }: Props) {
  const [layout, setLayout] = useState<Layout>("A");
  const [open, setOpen] = useState(false);
  const menuId = useId();
  const menu = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open) return;

    function onPointerDown(event: PointerEvent) {
      if (event.target instanceof Node && !menu.current?.contains(event.target)) {
        setOpen(false);
      }
    }

    function onKeyDown(event: KeyboardEvent) {
      if (event.key === "Escape") {
        event.preventDefault();
        setOpen(false);
        trigger.current?.focus();
      }
    }

    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const pinned = layout === "B"
    ? items.filter((item) => item.view === "conflicts" || item.view === "sync")
    : [];
  const menuItems = items.filter((item) => !pinned.includes(item));
  const notices = menuItems.filter((item) => item.tone !== undefined);
  const menuLabel = layout === "A" ? "メニュー" : "その他";
  const notificationLabel = notices
    .map((item) => item.label + " " + item.count)
    .join("、");
  const menuTone = notices.some((item) => item.tone === "urgent")
    ? " is-urgent"
    : notices.length > 0 ? " is-some" : "";

  function changeLayout(next: Layout) {
    setLayout(next);
    setOpen(false);
  }

  function selectMenuItem(view: AttentionView) {
    onSelect(view);
    setOpen(false);
    trigger.current?.focus();
  }

  return (
    <nav className="attention-nav proposal-nav" aria-label="気にかけること">
      <div className="proposal-switch" role="group" aria-label="UI案切り替え">
        <button type="button" aria-pressed={layout === "A"} title="全機能をメニューに集約"
          onClick={() => changeLayout("A")}>
          A案
        </button>
        <button type="button" aria-pressed={layout === "B"} title="要判断と取り込みを常時表示"
          onClick={() => changeLayout("B")}>
          B案
        </button>
      </div>

      {pinned.map((item) => (
        <AttentionButton key={item.view} item={item} active={activeView === item.view}
          onClick={() => {
            setOpen(false);
            onSelect(item.view);
          }} />
      ))}

      <div className="proposal-menu" ref={menu}>
        <button
          type="button"
          ref={trigger}
          className={"attention-button proposal-menu-trigger" + menuTone}
          aria-expanded={open}
          aria-controls={open ? menuId : undefined}
          aria-label={notificationLabel ? menuLabel + "、" + notificationLabel : menuLabel}
          title={notificationLabel || undefined}
          onClick={() => setOpen(!open)}
        >
          <span className="proposal-menu-icon" aria-hidden="true">☰</span>
          <span>{menuLabel}</span>
          {notices.length > 0 && <span className="proposal-menu-badge" aria-hidden="true">要確認</span>}
        </button>

        {open && (
          <div className="proposal-menu-panel" id={menuId}>
            {menuItems.map((item) => (
              <AttentionButton key={item.view} item={item} active={activeView === item.view}
                onClick={() => selectMenuItem(item.view)} />
            ))}
          </div>
        )}
      </div>
    </nav>
  );
}
