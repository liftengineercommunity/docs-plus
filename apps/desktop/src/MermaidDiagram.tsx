import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { Mermaid, MermaidConfig } from "mermaid";
import { errorMessage } from "./useRequest";

/**
 * Mermaid は大きいので、図のある文書を開いたときに初めて読み込む。読み込みは一度だけ。
 * 失敗した Promise を持ち続けると以後どの図も描けないので、失敗したら捨てて次の図で読み込み直す
 */
let loading: Promise<Mermaid> | undefined;
function loadMermaid(): Promise<Mermaid> {
  loading ??= import("mermaid").then(
    (module) => module.default,
    (error: unknown) => {
      loading = undefined;
      throw error;
    },
  );
  return loading;
}

/**
 * mermaid.render は描き始めに、渡した id の要素を document から消す。表示中の図と同じ id で
 * 描き直すと、配色を変えたときに表示中の図が消えるので、描くたびに別の id を使う
 */
let renderCount = 0;

const DARK = "(prefers-color-scheme: dark)";

/** OS の配色。変わったら図を描き直すために購読する */
function useDarkScheme(): boolean {
  const [dark, setDark] = useState(() => matchMedia(DARK).matches);
  useEffect(() => {
    const query = matchMedia(DARK);
    const update = () => setDark(query.matches);
    query.addEventListener("change", update);
    return () => query.removeEventListener("change", update);
  }, []);
  return dark;
}

/** 図の配色は App.css の --diagram-* から作る。色を CSS の 1 か所で決めるため */
function themeConfig(dark: boolean): MermaidConfig {
  const style = getComputedStyle(document.documentElement);
  const token = (name: string) => style.getPropertyValue("--diagram-" + name).trim();
  const surface = token("surface");
  const node = token("node");
  const border = token("border");
  const line = token("line");
  const text = token("text");
  const group = token("group");
  const note = token("note");
  const noteBorder = token("note-border");
  return {
    startOnLoad: false,
    securityLevel: "strict",
    suppressErrorRendering: true,
    theme: "base",
    fontFamily: getComputedStyle(document.body).fontFamily,
    themeVariables: {
      darkMode: dark,
      fontSize: "14px",
      background: surface,
      textColor: text,
      lineColor: line,
      // ノード（flowchart の箱・ER の実体・状態・シーケンスの参加者）
      primaryColor: node,
      primaryBorderColor: border,
      primaryTextColor: text,
      mainBkg: node,
      nodeBorder: border,
      nodeTextColor: text,
      // まとまり（subgraph・複合状態）は面より一段沈めて、箱と区別する
      secondaryColor: group,
      secondaryBorderColor: border,
      secondaryTextColor: text,
      tertiaryColor: group,
      tertiaryBorderColor: border,
      tertiaryTextColor: text,
      clusterBkg: group,
      clusterBorder: border,
      titleColor: text,
      edgeLabelBackground: surface,
      // ノートだけ色を変えて、補足だと分かるようにする（強調は少しだけ）
      noteBkgColor: note,
      noteBorderColor: noteBorder,
      noteTextColor: text,
      // シーケンス図
      actorBkg: node,
      actorBorder: border,
      actorTextColor: text,
      actorLineColor: line,
      signalColor: line,
      signalTextColor: text,
      labelBoxBkgColor: node,
      labelBoxBorderColor: border,
      labelTextColor: text,
      loopTextColor: text,
      activationBkgColor: group,
      activationBorderColor: border,
      sequenceNumberColor: surface,
      // ER 図の属性の行。1 行おきに面を変えて、横に読みやすくする
      attributeBackgroundColorOdd: node,
      attributeBackgroundColorEven: group,
      // 状態遷移図の開始・終了の点
      specialStateColor: line,
      innerEndBackground: line,
      labelBackgroundColor: surface,
    },
    // padding は箱の中の文字と枠の間（既定は 15）。横に長い図を少しでも幅に収めるために詰める
    flowchart: { useMaxWidth: true, padding: 12 },
    sequence: { useMaxWidth: true },
    er: { useMaxWidth: true },
    state: { useMaxWidth: true },
  };
}

const KINDS: [RegExp, string][] = [
  [/^(?:flowchart|graph)\b/, "フロー図"],
  [/^sequenceDiagram\b/, "シーケンス図"],
  [/^erDiagram\b/, "ER 図"],
  [/^stateDiagram(?:-v2)?\b/, "状態遷移図"],
  [/^classDiagram\b/, "クラス図"],
  [/^gantt\b/, "ガントチャート"],
];

/** 図の種類の名前。先頭の front matter（---）とコメント（%%）は飛ばして読む */
function diagramKind(source: string): string {
  const head = source
    .replace(/^\s*---[\s\S]*?---\s*/, "")
    .split("\n")
    .map((line) => line.trim())
    .find((line) => line && !line.startsWith("%%"));
  return KINDS.find(([pattern]) => head && pattern.test(head))?.[1] ?? "図";
}

/** 既定の表示で縮める下限。図の文字（14px）が 10.5px を下回ると読めないので、ここで止めて横にスクロールする */
const MIN_SCALE = 0.75;

type Rendered = { status: "loading" } | { status: "done"; svg: string } | { status: "error"; message: string };

/** ```mermaid のコードブロックを図として描く。描けなければ理由と元のコードを出す */
export default function MermaidDiagram({ source }: { source: string }) {
  const dark = useDarkScheme();
  const id = "mermaid-" + useId().replace(/[^\w-]/g, "");
  const [rendered, setRendered] = useState<Rendered>({ status: "loading" });
  /** 全体を見る: 文字が小さくなっても、図の全体を幅に収める */
  const [overview, setOverview] = useState(false);
  const [showSource, setShowSource] = useState(false);
  const [naturalWidth, setNaturalWidth] = useState(0);
  const [canvasWidth, setCanvasWidth] = useState(0);
  const canvas = useRef<HTMLDivElement>(null);

  useEffect(() => {
    let current = true;
    const renderId = id + "-" + ++renderCount;
    loadMermaid()
      .then(async (mermaid) => {
        mermaid.initialize(themeConfig(dark));
        const { svg } = await mermaid.render(renderId, source);
        if (current) setRendered({ status: "done", svg });
      })
      .catch((error: unknown) => {
        // 失敗した描画の作業用の要素が body に残ることがあるので片付ける
        document.getElementById("d" + renderId)?.remove();
        if (current) setRendered({ status: "error", message: errorMessage(error) });
      });
    return () => {
      current = false;
    };
  }, [id, source, dark]);

  // 図の原寸の幅（viewBox）と、置ける幅（面の内側）を測る
  useLayoutEffect(() => {
    const element = canvas.current;
    const svg = element?.querySelector("svg");
    if (!element || !svg) return;
    setNaturalWidth(svg.viewBox.baseVal?.width ?? 0);
    const observer = new ResizeObserver(([entry]) => setCanvasWidth(entry.contentRect.width));
    observer.observe(element);
    return () => observer.disconnect();
  }, [rendered]);

  // 既定は幅に合わせて縮めるが、MIN_SCALE より小さくはしない。はみ出す分は面の中で横にスクロールする
  const readableWidth = Math.min(naturalWidth, Math.max(canvasWidth, naturalWidth * MIN_SCALE));
  // + 1: 幅は小数で測れるので、1px 未満のずれではスクロールにしない
  const scrolls = naturalWidth > 0 && canvasWidth > 0 && readableWidth > canvasWidth + 1;
  useLayoutEffect(() => {
    const svg = canvas.current?.querySelector("svg");
    if (!svg || !naturalWidth) return;
    svg.style.width = overview ? "100%" : readableWidth + "px";
    svg.style.maxWidth = naturalWidth + "px";
  }, [overview, naturalWidth, readableWidth, rendered]);
  const kind = diagramKind(source);

  if (rendered.status === "error") {
    return (
      <figure className="diagram diagram-error">
        <p className="diagram-error-message" role="alert">{kind}を描けませんでした</p>
        <pre className="diagram-error-detail">{rendered.message}</pre>
        <pre><code>{source}</code></pre>
      </figure>
    );
  }

  return (
    <figure className="diagram" aria-busy={rendered.status === "loading"} aria-labelledby={id + "-kind"}>
      {/* 横にはみ出したときはキーボードでもスクロールできるよう、面にフォーカスを置ける。
          role="img" にすると図の中の文字が支援技術から読めなくなるので、svg をそのまま見せる */}
      <div
        ref={canvas}
        className="diagram-canvas"
        data-scrolls={scrolls && !overview ? "" : undefined}
        role={scrolls && !overview ? "group" : undefined}
        aria-labelledby={scrolls && !overview ? id + "-kind" : undefined}
        tabIndex={scrolls && !overview ? 0 : undefined}
        {...(rendered.status === "done"
          ? { dangerouslySetInnerHTML: { __html: rendered.svg } }
          : { children: <span className="diagram-placeholder">図を描いています…</span> })}
      />
      <figcaption className="diagram-bar">
        <span id={id + "-kind"} className="diagram-kind">{kind}</span>
        <span className="diagram-actions">
          {(scrolls || overview) && (
            <button type="button" className="diagram-action" onClick={() => setOverview(!overview)}>
              {overview ? "読める大きさで見る" : "全体を見る"}
            </button>
          )}
          <button type="button" className="diagram-action" aria-expanded={showSource}
            aria-controls={id + "-source"} onClick={() => setShowSource(!showSource)}>
            コード
          </button>
        </span>
      </figcaption>
      {showSource && <pre id={id + "-source"} className="diagram-source"><code>{source}</code></pre>}
    </figure>
  );
}
