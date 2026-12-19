# docs-plus 開発用コマンド
# 使い方: make <target>  (一覧は make help)

.DEFAULT_GOAL := help

UI_DIR := apps/desktop

.PHONY: help build release run test fmt fmt-check lint lint-fix check ci clean ui-install ui-dev ui-build ui-check ui-lint ui-test mac-package mac-release

help: ## コマンド一覧を表示
	@grep -E '^[a-zA-Z0-9_.-]+:.*?## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-10s\033[0m %s\n", $$1, $$2}'

build: ## デバッグビルド
	cargo build

release: ## リリースビルド
	cargo build --release

run: ## 実行 (引数は ARGS="..." で渡す)
	cargo run -p docs-plus -- $(ARGS)

test: ## テスト実行
	cargo test --locked

fmt: ## コード整形
	cargo fmt --all

fmt-check: ## 整形チェック (変更はしない)
	cargo fmt --all -- --check

lint: ## clippy による静的解析 (警告はエラー扱い)
	cargo clippy --locked --all-targets -- -D warnings

# cargo は SHA-256 形式の git リポジトリを認識できず「VCS なし」と判定するため、
# 未コミットの変更がないことをここで確かめてから --allow-no-vcs で実行する
lint-fix: ## clippy の提案を自動で適用 (未コミットの変更があると止まる)
	@git diff --quiet HEAD && test -z "$$(git ls-files --others --exclude-standard)" \
		|| { echo "未コミットの変更があります。コミットするか stash してから実行してください" >&2; exit 1; }
	cargo clippy --fix --locked --all-targets --allow-no-vcs

check: ## 型チェックのみ (ビルドより高速)
	cargo check --all-targets

ci: ## CI 相当のチェックを順に実行 (fmt-check → lint → test → ui-check)
	$(MAKE) --no-print-directory fmt-check
	$(MAKE) --no-print-directory lint
	$(MAKE) --no-print-directory test
	$(MAKE) --no-print-directory ui-check

clean: ## ビルド成果物を削除
	cargo clean
	rm -rf $(UI_DIR)/dist

ui-install: ## デスクトップアプリの依存をインストール
	pnpm --dir $(UI_DIR) install --frozen-lockfile

ui-dev: ## デスクトップアプリを開発起動
	pnpm --dir $(UI_DIR) tauri dev

ui-build: ## デスクトップアプリの配布用バンドルをビルド
	pnpm --dir $(UI_DIR) tauri build

ui-check: ## デスクトップアプリのフロントエンドの型チェックとビルド
	pnpm --dir $(UI_DIR) build

ui-lint: ## デスクトップアプリの Rust 側を clippy で静的解析
	cargo clippy --locked -p docs-plus-desktop --all-targets -- -D warnings

ui-test: ## デスクトップアプリの Rust 側をテスト実行
	cargo test --locked -p docs-plus-desktop

mac-package: ## Apple Silicon の Mac 向けの配布物を target/dist に作る
	scripts/package-macos.sh

# 長いビルドの前に、載せられる状態かを確かめる
mac-release: ## Mac の配布物を作り、GitHub の下書きの Release に載せる (公開は GitHub の画面で行う)
	scripts/release-draft.sh check
	scripts/package-macos.sh
	scripts/release-draft.sh macos-arm64
