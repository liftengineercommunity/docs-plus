// 最初の描画の前に、選んだ配色（src/theme.ts）をルートの data-theme に当てる。
// main.tsx（type="module"）は読み込みを待たずに描画が進むので、そこで当てると、開いた直後に
// ライトの配色が一瞬見えることがある。
// CSP（script-src は 'self'）で index.html に直接書けないので、別のファイルにしている。
// src/theme.ts の applyTheme と同じ決め方にそろえる
(function () {
  var theme;
  try {
    theme = localStorage.getItem("theme");
  } catch (error) {
    theme = null;
  }
  var dark = theme === "dark" || (theme !== "light" && matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
})();
