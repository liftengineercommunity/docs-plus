export type AttentionView = "conflicts" | "review" | "stars" | "branches" | "audit" | "sync";
export type NavigationView = "results" | AttentionView;

export interface AttentionItem {
  view: AttentionView;
  label: string;
  count?: number | "!" | "…" | "?";
  tone?: "urgent" | "some";
}

export const NAVIGATION_ORDER = [
  "results", "stars", "conflicts", "review", "branches", "sync", "audit",
] as const satisfies readonly NavigationView[];

const icons: Record<NavigationView, string> = {
  results: "▤",
  stars: "☆",
  conflicts: "◇",
  review: "☑",
  branches: "⑂",
  sync: "↓",
  audit: "◉",
};

interface Props {
  items: AttentionItem[];
  activeView: NavigationView;
  collapsed: boolean;
  disabled: boolean;
  onSelect: (view: NavigationView) => void;
  onToggle: () => void;
}

export default function AttentionNavigation({
  items, activeView, collapsed, disabled, onSelect, onToggle,
}: Props) {
  return (
    <nav className="workspace-nav" aria-label="画面切り替え">
      <button type="button" className="nav-collapse" onClick={onToggle} aria-expanded={!collapsed}
        title={collapsed ? "サイドバーを展開" : "サイドバーを折りたたむ"}
        aria-label={collapsed ? "サイドバーを展開" : "サイドバーを折りたたむ"}>
        <span className="nav-icon" aria-hidden="true">☰</span>
        <span className="nav-label">メニュー</span>
      </button>
      {NAVIGATION_ORDER.map((view, index) => {
        const item = items.find((entry) => entry.view === view);
        const label = item?.label ?? "文書一覧";
        const count = item?.count;
        const accessibleLabel = count === undefined ? label : label + " " + count;
        return (
          <button key={view} type="button" className={"nav-item" + (item?.tone ? " is-" + item.tone : "")}
            aria-pressed={activeView === view} aria-label={accessibleLabel}
            title={accessibleLabel + "（Ctrl/⌘ + " + (index + 1) + "）"}
            aria-keyshortcuts={"Control+" + (index + 1) + " Meta+" + (index + 1)}
            disabled={disabled} onClick={() => onSelect(view)}>
            <span className="nav-icon" aria-hidden="true">{icons[view]}</span>
            <span className="nav-label">{label}</span>
            {count !== undefined && <span className="nav-count">{count}</span>}
          </button>
        );
      })}
    </nav>
  );
}
