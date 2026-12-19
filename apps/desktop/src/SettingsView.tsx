import type { Density, Preferences, Theme } from "./WorkspacePreferences";

interface Props {
  preferences: Preferences;
  onTheme: (theme: Theme) => void;
  onDensity: (density: Density) => void;
  onSidebar: (collapsed: boolean) => void;
  onResetLayout: () => void;
  onClose: () => void;
}

export default function SettingsView({
  preferences, onTheme, onDensity, onSidebar, onResetLayout, onClose,
}: Props) {
  return (
    <section className="settings-view" aria-label="設定">
      <div className="settings-header">
        <h2>設定</h2>
        <button type="button" className="workspace-button" onClick={onClose}>← 戻る</button>
      </div>
      <div className="setting-row">
        <h3>UIレイアウト</h3>
        <div className="setting-choices" role="group" aria-label="UIレイアウト">
          <button type="button" className="workspace-button" aria-pressed="true">A案</button>
          <button type="button" className="workspace-button" disabled>B案（準備中）</button>
        </div>
      </div>
      <div className="setting-row">
        <h3>テーマ</h3>
        <div className="setting-choices" role="group" aria-label="テーマ">
          {([["system", "システム"], ["light", "ライト"], ["dark", "ダーク"]] as const).map(([value, label]) => (
            <button key={value} type="button" className="workspace-button"
              aria-pressed={preferences.theme === value} onClick={() => onTheme(value)}>{label}</button>
          ))}
        </div>
      </div>
      <div className="setting-row">
        <h3>表示密度</h3>
        <div className="setting-choices" role="group" aria-label="表示密度">
          {([["standard", "標準"], ["compact", "コンパクト"]] as const).map(([value, label]) => (
            <button key={value} type="button" className="workspace-button"
              aria-pressed={preferences.density === value} onClick={() => onDensity(value)}>{label}</button>
          ))}
        </div>
      </div>
      <div className="setting-row">
        <h3>サイドバー</h3>
        <div className="setting-choices" role="group" aria-label="サイドバー">
          <button type="button" className="workspace-button" aria-pressed={!preferences.sidebarCollapsed}
            onClick={() => onSidebar(false)}>展開</button>
          <button type="button" className="workspace-button" aria-pressed={preferences.sidebarCollapsed}
            onClick={() => onSidebar(true)}>アイコンのみ</button>
        </div>
      </div>
      <div className="setting-row">
        <h3>ウィンドウ配置</h3>
        <button type="button" className="workspace-button" onClick={onResetLayout}>既定の配置に戻す</button>
      </div>
      <div className="setting-row shortcuts">
        <h3>ショートカット</h3>
        <dl>
          <div><dt>検索</dt><dd><kbd>Ctrl / ⌘</kbd> + <kbd>K</kbd></dd></div>
          <div><dt>文書一覧 ～ 監査</dt><dd><kbd>Ctrl / ⌘</kbd> + <kbd>1</kbd> ～ <kbd>7</kbd></dd></div>
          <div><dt>設定</dt><dd><kbd>Ctrl / ⌘</kbd> + <kbd>,</kbd></dd></div>
          <div><dt>ペインの拡大・縮小</dt><dd><kbd>Ctrl / ⌘</kbd> + <kbd>+</kbd> / <kbd>−</kbd></dd></div>
          <div><dt>拡大を解除</dt><dd><kbd>Ctrl / ⌘</kbd> + <kbd>0</kbd></dd></div>
        </dl>
      </div>
    </section>
  );
}
