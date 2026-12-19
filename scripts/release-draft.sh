#!/bin/bash
# target/dist/<os>-<arch>/ の配布物を、今の版の Release に載せる。どの OS からも同じように使う
# （Windows では Git Bash で動かす）。
#   scripts/release-draft.sh check           載せられる状態か確かめるだけ（長いビルドの前に呼ぶ）
#   scripts/release-draft.sh <os>-<arch>     載せる。Release が無ければ下書きで作る
#
# 1 つの版に入れるものは、どの OS の分も同じコミットから作る。公開は GitHub の画面で人が行う。
# 公開したあとは、まだ無い OS の分を足すことだけできる（配ったファイルは差し替えない）
set -euo pipefail
cd "$(dirname "$0")/.."

die() { echo "$1" >&2; exit 1; }
[ $# -eq 1 ] || die "使い方: $0 check | <os>-<arch>"

version_of() { sed -nE 's/^ *"?version"?[ :=]+"([^"]+)".*/\1/p' "$1" | head -1; }
version=$(version_of apps/desktop/src-tauri/tauri.conf.json)
[ -n "$version" ] || die "tauri.conf.json の版を読めません"
for file in apps/desktop/src-tauri/Cargo.toml crates/docs-plus/Cargo.toml; do
  [ "$(version_of "$file")" = "$version" ] || die "$file の版が tauri.conf.json（$version）と違います"
done
tag="v$version"

[ -z "$(git status --porcelain)" ] || die "未コミットの変更があります"
commit=$(git rev-parse HEAD)
git fetch -q origin
[ -n "$(git branch -r --contains "$commit")" ] || die "今のコミットがまだ push されていません"

# draft・published・none。「無い」と「確かめられない」を取り違えて作り直さないよう、一覧から探す
state=$(gh release list --limit 1000 --json tagName,isDraft \
  --jq "[.[] | select(.tagName == \"$tag\") | if .isDraft then \"draft\" else \"published\" end][0] // \"none\"")
case "$state" in
  draft) released=$(gh release view "$tag" --json targetCommitish --jq .targetCommitish) ;;
  published)
    git fetch -q origin "refs/tags/$tag:refs/tags/$tag"
    released=$(git rev-parse "$tag^{commit}")
    ;;
  none) released=$commit ;;
  *) die "Release の状態を確かめられませんでした: $state" ;;
esac
[ "$released" = "$commit" ] || die "$tag は別のコミット（$released）から作られています。
そのコミットに切り替えて作り直すか、下書きを作り直すなら先に消してください: gh release delete $tag"

if [ "$1" = check ]; then exit 0; fi

dir=target/dist/$1
[ -f "$dir/SHA256SUMS-$1" ] || die "$dir に配布物がありません。先に scripts/package-* で作ってください"
case "$state" in
  none) gh release create "$tag" --draft --target "$commit" --title "$tag" --generate-notes "$dir"/* ;;
  draft) gh release upload "$tag" --clobber "$dir"/* ;;
  published) gh release upload "$tag" "$dir"/* ;;
esac
echo "$tag に $1 の分を載せました。下書きなら、GitHub の Releases で確かめて公開してください"
