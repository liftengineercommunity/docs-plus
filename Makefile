# docs-plus 開発用コマンド
# 使い方: make <target>  (一覧は make help)

.DEFAULT_GOAL := help

.PHONY: help build release run test fmt fmt-check lint check ci clean

help: ## コマンド一覧を表示
	@grep -E '^[a-zA-Z0-9_.-]+:.*?## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-10s\033[0m %s\n", $$1, $$2}'

build: ## デバッグビルド
	cargo build

release: ## リリースビルド
	cargo build --release

run: ## 実行 (引数は ARGS="..." で渡す)
	cargo run -- $(ARGS)

test: ## テスト実行
	cargo test --locked

fmt: ## コード整形
	cargo fmt --all

fmt-check: ## 整形チェック (変更はしない)
	cargo fmt --all -- --check

lint: ## clippy による静的解析 (警告はエラー扱い)
	cargo clippy --locked --all-targets -- -D warnings

check: ## 型チェックのみ (ビルドより高速)
	cargo check --all-targets

ci: ## CI 相当のチェックを順に実行 (fmt-check → lint → test)
	$(MAKE) --no-print-directory fmt-check
	$(MAKE) --no-print-directory lint
	$(MAKE) --no-print-directory test

clean: ## ビルド成果物を削除
	cargo clean
