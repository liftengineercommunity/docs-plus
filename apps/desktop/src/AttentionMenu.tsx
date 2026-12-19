// ヘッダーのメニュー。要判断・確認が要る文書などの一覧への入口を 1 つのボタンにまとめる（#128）。
//
// popover・invoker commands・anchor positioning は、Tauri の WebKit（macOS の Safari 17〜18・WebKitGTK）で
// 揃わないので使わない。開閉と位置は React と CSS で持ち、キーボードの操作は ARIA の menu の作法に従う。
import { useEffect, useId, useRef, useState } from "react";
import type { KeyboardEvent } from "react";

export interface MenuItem<V extends string> {
  view: V;
  label: string;
  /** 件数。読み込み中は "…"、読めなければ "!"。件数を出さない項目は undefined */
  count?: number | string;
  /** 対応が要るときの強さ。urgent は人間の判断待ち（要判断）、some は見ておきたいもの */
  tone?: "urgent" | "some";
  /** 閉じたままのボタンに添える短い名前。対応が要るときだけ出す */
  badge?: string;
}

export default function AttentionMenu<V extends string>({ items, current, onSelect }: {
  /** 先頭は左のペインの既定（検索結果・文書の一覧）。ボタンにはそれ以外を選んでいるときだけ名前を出す */
  items: MenuItem<V>[];
  current: V;
  onSelect: (view: V) => void;
}) {
  const [open, setOpen] = useState(false);
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  /** 開いたあとにフォーカスを置く項目。マウスで開いたときはボタンに残す（null） */
  const focusOnOpen = useRef<"first" | "last" | null>(null);

  const menuItems = () => [...(menu.current?.querySelectorAll<HTMLElement>("[role=menuitemradio]") ?? [])];

  useEffect(() => {
    if (!open) return;
    const items = menuItems();
    if (focusOnOpen.current) items[focusOnOpen.current === "first" ? 0 : items.length - 1]?.focus();
    focusOnOpen.current = null;
    // メニューの外を押す・外へフォーカスが移ったら閉じる
    const closeOutside = (event: Event) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", closeOutside);
    document.addEventListener("focusin", closeOutside);
    return () => {
      document.removeEventListener("pointerdown", closeOutside);
      document.removeEventListener("focusin", closeOutside);
    };
  }, [open]);

  const openWith = (focus: "first" | "last" | null) => {
    focusOnOpen.current = focus;
    setOpen(true);
  };
  const close = () => {
    setOpen(false);
    trigger.current?.focus();
  };

  const onTriggerKeyDown = (event: KeyboardEvent) => {
    // マウスで開いたあとは、フォーカスがボタンにある
    if (event.key === "Escape" && open) {
      event.preventDefault();
      close();
      return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    event.preventDefault();
    const focus = event.key === "ArrowDown" ? "first" : "last";
    // マウスで開いたあとでも、矢印キーで中に入れる
    if (open) menuItems()[focus === "first" ? 0 : menuItems().length - 1]?.focus();
    else openWith(focus);
  };

  const onMenuKeyDown = (event: KeyboardEvent) => {
    const items = menuItems();
    const at = items.indexOf(document.activeElement as HTMLElement);
    const next = {
      ArrowDown: (at + 1) % items.length,
      ArrowUp: (at - 1 + items.length) % items.length,
      Home: 0,
      End: items.length - 1,
    }[event.key];
    if (next !== undefined) {
      event.preventDefault();
      items[next]?.focus();
    } else if (event.key === "Escape") {
      event.preventDefault();
      close();
    } else if (event.key === "Tab") {
      // Tab はメニューを抜ける。項目を 1 つずつ辿らせない。フォーカスしている項目が消えると、次にどこへ
      // 進むかがブラウザしだいになるので、先にボタンへ戻し、そこから既定の動きで進ませる。
      // Shift + Tab の戻り先はボタンなので、既定の動きは止める（ボタンの前まで戻ってしまう）
      if (event.shiftKey) event.preventDefault();
      close();
    }
  };

  const [home] = items;
  const selected = items.find((item) => item.view === current);
  const badges = items.filter((item) => item.badge && item.tone);

  return (
    <div ref={root} className="menu">
      <button
        ref={trigger}
        id={id + "-trigger"}
        type="button"
        className="menu-trigger"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? id + "-menu" : undefined}
        // キーボードの Enter・Space から来た click は detail が 0。そのときだけ先頭の項目へ入る
        onClick={(event) => {
          // macOS の WebKit は、ボタンを押してもフォーカスを当てない。当てておかないと Esc・↑↓ が届かない
          event.currentTarget.focus();
          if (open) setOpen(false);
          else openWith(event.detail === 0 ? "first" : null);
        }}
        onKeyDown={onTriggerKeyDown}
      >
        <span aria-hidden="true">☰</span>
        <span>メニュー{selected && selected !== home && <span className="menu-current">：{selected.label}</span>}</span>
        {badges.map((item) => (
          <span key={item.view} className={"menu-badge is-" + item.tone}>
            {item.badge} {item.count}
          </span>
        ))}
      </button>
      {open && (
        <div ref={menu} id={id + "-menu"} className="menu-list" role="menu" aria-labelledby={id + "-trigger"}
          onKeyDown={onMenuKeyDown}>
          {items.map((item) => (
            <button
              key={item.view}
              type="button"
              role="menuitemradio"
              aria-checked={item.view === current}
              tabIndex={-1}
              className={"menu-item" + (item.tone ? " is-" + item.tone : "")}
              // マウスで指した項目にフォーカスを合わせ、指しているものとキーで動かすものを 1 つにする
              onPointerMove={(event) => event.currentTarget.focus()}
              onClick={() => {
                onSelect(item.view);
                close();
              }}
            >
              <span className="menu-item-label">{item.label}</span>
              {item.count !== undefined && <span className="menu-item-count">{item.count}</span>}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
