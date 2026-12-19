import { createContext, useEffect, useLayoutEffect, useState } from "react";
import type { Pane } from "./usePaneZoom";

export type Theme = "system" | "light" | "dark";
export type Density = "standard" | "compact";
export type DockSide = "left" | "right" | "top" | "bottom";

export interface FloatPosition {
  x: number;
  y: number;
}

export interface DockLayout {
  /** 一覧ペインの位置と、ドック時に占める割合。 */
  side: DockSide;
  split: number;
  floating: Partial<Record<Pane, FloatPosition>>;
}

export interface Preferences {
  theme: Theme;
  density: Density;
  sidebarCollapsed: boolean;
  dock: DockLayout;
}

export const DEFAULT_DOCK_LAYOUT: DockLayout = { side: "left", split: 0.4, floating: {} };
const defaults: Preferences = {
  theme: "system",
  density: "standard",
  sidebarCollapsed: false,
  dock: DEFAULT_DOCK_LAYOUT,
};
const STORAGE_KEY = "docs-plus:desktop-preferences";

function object(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? value as Record<string, unknown> : {};
}

function fraction(value: unknown, fallback: number, min = 0, max = 1): number {
  return typeof value === "number" && Number.isFinite(value)
    ? Math.max(min, Math.min(max, value))
    : fallback;
}

function readPreferences(): Preferences {
  try {
    const saved = object(JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "{}"));
    const dock = object(saved.dock);
    const savedFloating = object(dock.floating);
    const floating: DockLayout["floating"] = {};
    for (const pane of ["results", "doc"] as const) {
      const position = savedFloating[pane];
      if (position && typeof position === "object") {
        const { x, y } = object(position);
        floating[pane] = { x: fraction(x, 0.5), y: fraction(y, 0.5) };
      }
    }
    const side = dock.side;
    return {
      theme: saved.theme === "light" || saved.theme === "dark" ? saved.theme : "system",
      density: saved.density === "compact" ? "compact" : "standard",
      sidebarCollapsed: saved.sidebarCollapsed === true,
      dock: {
        side: side === "right" || side === "top" || side === "bottom" ? side : "left",
        split: fraction(dock.split, defaults.dock.split, 0.25, 0.75),
        floating,
      },
    };
  } catch {
    return defaults;
  }
}

export function usePreferences() {
  const [preferences, setPreferences] = useState(readPreferences);
  useEffect(() => {
    try {
      localStorage.setItem(STORAGE_KEY, JSON.stringify(preferences));
    } catch {
      // 保存できない環境でも、現在のセッションでは設定を使える。
    }
  }, [preferences]);
  return { preferences, setPreferences };
}

export const DarkThemeContext = createContext(false);

/** 手動設定と OS の変更を同じ配色に反映する。 */
export function useTheme(theme: Theme): boolean {
  const [systemDark, setSystemDark] = useState(() => matchMedia("(prefers-color-scheme: dark)").matches);
  useEffect(() => {
    const query = matchMedia("(prefers-color-scheme: dark)");
    const update = () => setSystemDark(query.matches);
    update();
    query.addEventListener("change", update);
    return () => query.removeEventListener("change", update);
  }, []);

  const dark = theme === "dark" || (theme === "system" && systemDark);
  useLayoutEffect(() => {
    document.documentElement.dataset.theme = dark ? "dark" : "light";
  }, [dark]);
  return dark;
}
