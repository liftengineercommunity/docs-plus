import { useState } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { BranchInfo } from "./api";
import { Notice } from "./presentation";
import { errorMessage } from "./useRequest";

const STAGE_LABEL: Record<BranchInfo["stage"], string> = {
  local_only: "未 push",
  pushed: "レビュー待ち",
  merged_on_origin: "マージ済み（未取り込み）",
  synced: "取り込み済み",
};

/** 自分のブランチの一覧。push・PR・取り込みは AI クライアントや git で行うので、ここでは見るだけ */
export default function BranchView({ branches, back }: { branches: BranchInfo[]; back: () => void }) {
  const [linkError, setLinkError] = useState<string>();
  return (
    <section aria-labelledby="branch-heading">
      <div className="attention-head">
        <button type="button" className="link-button" onClick={back}>← 検索結果に戻る</button>
        <h2 id="branch-heading">自分のブランチ</h2>
        <p className="hint">docs+ が書き込んだブランチです。stage は git から毎回出しています。</p>
      </div>
      {linkError && <div className="banner"><Notice error={linkError} /></div>}
      {branches.length === 0 ? <div className="placeholder">docs+ で書き込んだブランチはありません。</div> : (
        <ul className="attention-list">
          {branches.map((branch) => (
            <li key={branch.branch} className="attention-item">
              <p className="attention-desc"><code>{branch.branch}</code></p>
              <p className="doc-meta">
                <span className={"badge stage-" + branch.stage}>{STAGE_LABEL[branch.stage]}</span>
                {branch.pr_url && (
                  <a className="link" href={branch.pr_url} onClick={(event) => {
                    event.preventDefault();
                    openUrl(branch.pr_url!).catch((error: unknown) => {
                      setLinkError("PR のページを開けませんでした（" + errorMessage(error) + "）");
                    });
                  }}>GitHub で PR を開く・作る</a>
                )}
              </p>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
