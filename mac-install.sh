#!/bin/sh
# docs+ を Apple Silicon の Mac に入れる。もう一度実行すると、新しい版に入れ替わる。
#   curl -fsSL https://raw.githubusercontent.com/liftengineercommunity/docs-plus/main/mac-install.sh | sh
#
# 変えられるもの（環境変数）:
#   DOCS_PLUS_APP_DIR   アプリの置き場所（既定は /Applications。書き込めなければ ~/Applications）
#   DOCS_PLUS_BIN_DIR   コマンドの置き場所（既定は ~/.local/bin）
#   DOCS_PLUS_BASE_URL  取ってくる場所（既定は GitHub の最新の Release）
set -eu

# scripts/package-macos.sh と同じ名前
APP_TAR=docs-plus-app-macos-arm64.tar.gz
CLI_TAR=docs-plus-macos-arm64.tar.gz
SUMS=SHA256SUMS-macos-arm64
BUNDLE_ID=com.docsplus.desktop

die() { echo "docs+ を入れられませんでした: $1" >&2; exit 1; }

# 全体を関数にして最後に呼ぶ。curl | sh の途中で通信が切れても、途中までの内容を実行しない
main() {
  [ "$(uname -s)" = Darwin ] || die "macOS 専用です"
  # Rosetta の中では uname -m が x86_64 になるので、CPU に聞く
  [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = 1 ] || die "Apple Silicon（M1 以降）の Mac 専用です"

  base=${DOCS_PLUS_BASE_URL:-https://github.com/liftengineercommunity/docs-plus/releases/latest/download}
  bin_dir=${DOCS_PLUS_BIN_DIR:-$HOME/.local/bin}
  if [ -n "${DOCS_PLUS_APP_DIR:-}" ]; then app_dir=$DOCS_PLUS_APP_DIR
  elif [ -w /Applications ]; then app_dir=/Applications
  else app_dir=$HOME/Applications
  fi
  app=$app_dir/docs-plus.app

  # 同じ名前の、別のアプリを消さない
  if [ -e "$app" ]; then
    id=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$app/Contents/Info.plist" 2>/dev/null || true)
    [ "$id" = "$BUNDLE_ID" ] || die "$app に別のアプリがあります"
  fi

  mkdir -p "$app_dir" "$bin_dir"
  tmp=$(mktemp -d)
  # 入れ替えは同じディスクの中の mv で済ませたいので、置き場所の中に作業用のフォルダを作る
  stage=$(mktemp -d "$app_dir/.docs-plus.XXXXXX")
  trap 'rm -rf "$tmp" "$stage"' EXIT
  trap 'exit 1' HUP INT TERM

  echo "ダウンロードしています…"
  for file in "$SUMS" "$APP_TAR" "$CLI_TAR"; do
    curl -fsSL --retry 2 -o "$tmp/$file" "$base/$file" || die "$base/$file を取れませんでした"
  done
  for file in "$APP_TAR" "$CLI_TAR"; do
    grep -q "  $file\$" "$tmp/$SUMS" || die "$SUMS に $file がありません"
  done
  (cd "$tmp" && shasum -a 256 -c "$SUMS" >/dev/null) || die "ダウンロードしたファイルが壊れています（SHA-256 が合いません）"

  tar -xzf "$tmp/$APP_TAR" -C "$stage"
  tar -xzf "$tmp/$CLI_TAR" -C "$tmp"
  if [ -e "$app" ]; then mv "$app" "$stage/old.app"; fi
  if ! mv "$stage/docs-plus.app" "$app"; then
    if [ -e "$stage/old.app" ]; then mv "$stage/old.app" "$app"; fi
    die "$app に置けませんでした"
  fi

  # 上書きではなく置き換える。動いている最中のファイルを書き換えると、macOS が署名の不一致で落とすことがある
  cp "$tmp/docs-plus" "$bin_dir/.docs-plus.new"
  mv -f "$bin_dir/.docs-plus.new" "$bin_dir/docs-plus"
  write_launcher > "$bin_dir/.docs-plus-app.new"
  chmod 755 "$bin_dir/.docs-plus-app.new"
  mv -f "$bin_dir/.docs-plus-app.new" "$bin_dir/docs-plus-app"

  cat <<MESSAGE

docs+ $("$bin_dir/docs-plus" --version | awk '{print $2}') を入れました。
  アプリ    $app
  コマンド  $bin_dir/docs-plus, $bin_dir/docs-plus-app

使い方（文書のあるリポジトリの中で）:
  docs-plus-app        アプリで開く（Finder から開くと、どのリポジトリか分からず読み込めません）
  docs-plus status     コマンドで状態を見る
  claude mcp add docs-plus -- "$bin_dir/docs-plus" mcp    AI（Claude Code）から使う

消すとき:
  rm -rf "$app" "$bin_dir/docs-plus" "$bin_dir/docs-plus-app"
MESSAGE
  case ":$PATH:" in
    *":$bin_dir:"*) ;;
    *) printf '\n%s に PATH が通っていません。~/.zshrc に次の行を足して、ターミナルを開き直してください:\n  export PATH="%s:$PATH"\n' "$bin_dir" "$bin_dir" ;;
  esac
}

# アプリは起動したときのフォルダか --repo でリポジトリを決める。Finder から開くとどちらも無いので、
# リポジトリを渡して開くコマンドを置く
write_launcher() {
  cat <<LAUNCHER
#!/bin/sh
# docs+ のアプリを、今いるリポジトリ（か、引数で渡したフォルダのリポジトリ）で開く。mac-install.sh が置いたもの
app='$(printf %s "$app" | sed "s/'/'\\\\''/g")'
LAUNCHER
  cat <<'LAUNCHER'
root=$(git -C "${1:-.}" rev-parse --show-toplevel) || exit 1
# PATH を渡す: アプリが動かす git が、Homebrew などで入れた認証の道具（gh など）を見つけられるように
exec open -n --env "PATH=$PATH" -a "$app" --args --repo "$root"
LAUNCHER
}

main "$@"
