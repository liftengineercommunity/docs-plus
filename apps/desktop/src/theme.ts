// 配色（システムに合わせる / ライト / ダーク）。git-log の lib/theme.ts にならう。
//
// git-log は色を light-dark() で決めているので color-scheme を固定するだけで切り替わるが、docs+ の App.css は
// 古い WebKitGTK でも動くよう light-dark() を使わない。そこで実際に使う配色（light / dark）をルートの
// data-theme に当て、App.css はダークの色を :root[data-theme="dark"] の 1 か所にだけ書く。
// 「システム」のときは OS の配色を見て当て、OS の配色が変わったら当て直す。
// Linux の WebKitGTK は GTK のテーマがライトだとダークを選べないので、画面からも選べるようにする。
import { useEffect, useState } from "react";

export type Theme = "system" | "light" | "dark";

export const THEMES: { value: Theme; label: string }[] = [
  { value: "system", label: "システム" },
  { value: "light", label: "ライト" },
  { value: "dark", label: "ダーク" },
];

/** localStorage の名前。public/theme-init.js と同じ */
const KEY = "theme";
const OS_DARK = matchMedia("(prefers-color-scheme: dark)");

function load(): Theme {
  try {
    const theme = localStorage.getItem(KEY);
    return theme === "light" || theme === "dark" ? theme : "system";
  } catch {
    return "system";
  }
}

let selected = load();

/** 配色をルートに当てる。最初の描画の前は public/theme-init.js が同じ決め方で当てている */
function applyTheme() {
  const dark = selected === "dark" || (selected === "system" && OS_DARK.matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
}

// theme-init.js が動かなかったとき（読み込めなかったなど）にも当てておく
applyTheme();
OS_DARK.addEventListener("change", applyTheme);

/** 選んでいる配色と、選び直す関数。選んだ配色は覚えておき、次に開いたときも使う */
export function useTheme(): [Theme, (theme: Theme) => void] {
  const [theme, setThemeState] = useState(selected);
  const setTheme = (next: Theme) => {
    selected = next;
    setThemeState(next);
    applyTheme();
    try {
      if (next === "system") localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, next);
    } catch {
      // 保存できなくても、開いている間は選んだ配色で表示を続ける
    }
  };
  return [theme, setTheme];
}

/** いま実際に使っている配色がダークか。画面で選び直したときも、OS の配色が変わったときも追う */
export function useDarkScheme(): boolean {
  const root = document.documentElement;
  const [dark, setDark] = useState(() => root.dataset.theme === "dark");
  useEffect(() => {
    const observer = new MutationObserver(() => setDark(root.dataset.theme === "dark"));
    observer.observe(root, { attributes: true, attributeFilter: ["data-theme"] });
    return () => observer.disconnect();
  }, [root]);
  return dark;
}
