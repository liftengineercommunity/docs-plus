//! `docs-plus init` の振る舞い。issue のシナリオをそのままテストにする。
mod common;

#[test]
fn init_prints_mcp_registration_examples() {
    let sandbox = common::Sandbox::repo("main");
    sandbox.write("documents/a.md", "# a\n");
    sandbox.commit("init");

    for config_message in ["作りました:", "すでにあります"] {
        let output = sandbox.docs_plus(&["init"]);
        assert_eq!(output.code, Some(0), "{}", output.stderr);

        let (setup_output, registration_output) = output
            .stdout
            .split_once("claude mcp add docs-plus -- docs-plus mcp\n")
            .expect("Claude Code の登録コマンドが出力されていません");
        assert!(
            setup_output.contains(config_message),
            "{config_message:?} が登録コマンドの前にありません\n{setup_output}"
        );
        assert!(
            registration_output.contains("docs-plus mcp --repo /path/to/repo"),
            "対象リポジトリを固定するコマンド例がありません"
        );
        let (_, json_output) = registration_output
            .split_once(".mcp.json の設定例")
            .expect(".mcp.json の設定例が出力されていません");
        let config = serde_json::Deserializer::from_str(json_output)
            .into_iter::<serde_json::Value>()
            .next()
            .expect("設定例に JSON がありません")
            .expect("設定例の JSON が不正です");
        let server = &config["mcpServers"]["docs-plus"];
        assert_eq!(server["command"], "docs-plus");
        assert_eq!(server["args"], serde_json::json!(["mcp"]));
        assert!(!sandbox.work.join(".mcp.json").exists());
    }
}

#[test]
fn init_prints_audit_workflow_example() {
    let sandbox = common::Sandbox::repo("main");
    sandbox.write("documents/a.md", "# a\n");
    sandbox.commit("init");

    for config_message in ["作りました:", "すでにあります"] {
        let output = sandbox.docs_plus(&["init"]);
        assert_eq!(output.code, Some(0), "{}", output.stderr);
        assert!(
            output.stdout.contains(config_message),
            "{config_message:?} が出力されていません\n{}",
            output.stdout
        );

        let (_, placement_hint) = output
            .stdout
            .split_once(".github/workflows/docs-plus-audit.yml")
            .expect("監査ワークフローの配置先が出力されていません");
        let (_, workflow_yaml) = placement_hint
            .split_once("\n\n")
            .expect("配置先の案内の後に監査ワークフローがありません");
        let workflow: serde_json::Value =
            serde_saphyr::from_str(workflow_yaml).expect("監査ワークフローの YAML が不正です");
        assert!(
            workflow["on"].get("pull_request").is_some(),
            "pull_request トリガーがありません"
        );
        assert_eq!(
            workflow["on"]["push"]["branches"],
            serde_json::json!(["main"])
        );
        assert!(workflow["on"].get("workflow_dispatch").is_some());
        assert_eq!(workflow["env"]["DOCS_PLUS_INSTALL"], "build");
        assert_eq!(workflow["permissions"]["contents"], "read");

        let audit = &workflow["jobs"]["audit"];
        let runner = audit["runs-on"]
            .as_str()
            .expect("監査ジョブにランナーの選択条件がありません");
        let expected_runner = r#"${{ github.event.repository.private &&
            github.event.pull_request.head.repo.full_name == github.repository &&
            vars.DOCS_PLUS_SELF_HOSTED == 'true' &&
            fromJSON('["self-hosted", "linux", "x64", "docs-plus-audit"]') ||
            'ubuntu-latest' }}"#;
        assert_eq!(
            runner.split_whitespace().collect::<Vec<_>>(),
            expected_runner.split_whitespace().collect::<Vec<_>>(),
            "監査ジョブのランナー選択条件が異なります"
        );

        let steps = audit["steps"]
            .as_array()
            .expect("監査ジョブの実行手順がありません");
        let [checkout, prepare, cache, install_step, audit_step] = steps.as_slice() else {
            panic!("チェックアウト、準備、キャッシュ、インストール、監査の手順が必要です");
        };
        assert!(
            checkout["uses"]
                .as_str()
                .is_some_and(|action| action.starts_with("actions/checkout@")),
            "最初の手順に actions/checkout が必要です"
        );
        assert_eq!(checkout["with"]["fetch-depth"], 0);
        assert_eq!(checkout["with"]["persist-credentials"], false);
        assert_eq!(prepare["id"], "prepare");
        assert!(prepare["run"].as_str().unwrap().contains("git ls-remote"));

        assert!(
            cache["uses"]
                .as_str()
                .unwrap()
                .starts_with("actions/cache@")
        );
        assert_eq!(
            cache["if"],
            "env.DOCS_PLUS_INSTALL == 'build' && runner.environment == 'github-hosted'"
        );
        assert_eq!(
            cache["with"]["path"],
            "${{ steps.prepare.outputs.root }}/bin/docs-plus"
        );
        assert!(
            cache["with"]["key"]
                .as_str()
                .unwrap()
                .ends_with("${{ steps.prepare.outputs.revision }}")
        );
        assert!(cache["with"].get("restore-keys").is_none());
        assert_eq!(
            install_step["if"],
            "env.DOCS_PLUS_INSTALL != 'build' || steps.cache.outputs.cache-hit != 'true'"
        );

        let install = install_step["run"]
            .as_str()
            .expect("docs-plus をインストールするスクリプトがありません");
        assert!(install.contains("case \"$DOCS_PLUS_INSTALL\" in"));
        assert!(install.contains("cargo +stable install --git"));
        assert!(install.contains("--rev \"$DOCS_PLUS_REVISION\""));
        assert!(install.contains("--root \"$INSTALL_ROOT\""));
        assert!(install.contains("/releases/$release/$DOCS_PLUS_ASSET"));
        assert_eq!(audit_step["if"], "github.event_name == 'pull_request'");
        assert_eq!(audit_step["run"], "\"$INSTALL_ROOT/bin/docs-plus\" audit");
        assert!(
            !sandbox
                .work
                .join(".github/workflows/docs-plus-audit.yml")
                .exists()
        );
    }
}

/// init: 設定ファイルを作る
mod creates_config {
    use crate::common::{Sandbox, count_lines};

    #[test]
    fn init_in_repo_without_config() {
        // 前提: コミットが1つ以上あり、`documents/` フォルダがあり、`.docs-plus/` が無いリポジトリ
        let sb = Sandbox::repo("trunk");
        sb.write("documents/a.md", "# a\n");
        sb.write(".gitignore", "target/\n");
        sb.commit("init");
        sb.add_origin("trunk");

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: `.docs-plus/config.toml` ができ、文書フォルダに `documents`、公開ブランチに origin/HEAD が指すブランチが書かれる。
        //         `.gitignore` に `.docs-plus/config.local.toml` が足される。作ったファイルが表示される
        let msg = format!("stdout:\n{}\nstderr:\n{}", r.stdout, r.stderr);
        assert_eq!(r.code, Some(0), "{msg}");
        let text = sb.read(".docs-plus/config.toml").expect("config.toml");
        let t: toml::Table = text.parse().unwrap();
        let docs = t["docs"].as_table().unwrap();
        let dirs: Vec<&str> = docs["dirs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(dirs, vec!["documents"], "{msg}");
        assert_eq!(docs["public_branch"].as_str(), Some("trunk"), "{msg}");
        let gi = sb.read(".gitignore").unwrap();
        assert_eq!(count_lines(&gi, "target/"), 1, "{gi}");
        assert_eq!(count_lines(&gi, ".docs-plus/config.local.toml"), 1, "{gi}");
        assert!(
            r.stdout.contains("作りました: .docs-plus/config.toml"),
            "{msg}"
        );
        // 監査ワークフローの例も、push の対象が公開ブランチ（trunk）になる
        assert!(r.stdout.contains("    branches: [trunk]\n"), "{msg}");
        assert!(r.stdout.contains("公開ブランチ（trunk）"), "{msg}");
    }

    #[test]
    fn init_in_repo_with_existing_config() {
        // 前提: `.docs-plus/config.toml` があり、利用者が `public_branch` を書き換えている
        let sb = Sandbox::repo("main");
        sb.write("documents/a.md", "# a\n");
        sb.commit("init");
        sb.add_origin("main");
        let first = sb.docs_plus(&["init"]);
        assert_eq!(
            first.code,
            Some(0),
            "stdout:\n{}\nstderr:\n{}",
            first.stdout,
            first.stderr
        );
        let edited = "[docs]\ndirs = [\"documents\"]\npublic_branch = \"release\"\n";
        sb.write(".docs-plus/config.toml", edited);

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: `.docs-plus/config.toml` の中身は変わらない。「すでにある」と表示される。`.gitignore` に同じ行が2回入ることもない
        let msg = format!("stdout:\n{}\nstderr:\n{}", r.stdout, r.stderr);
        assert_eq!(r.code, Some(0), "{msg}");
        assert_eq!(
            sb.read(".docs-plus/config.toml").as_deref(),
            Some(edited),
            "{msg}"
        );
        assert!(r.stdout.contains("すでにあります"), "{msg}");
        let gi = sb.read(".gitignore").unwrap();
        assert_eq!(count_lines(&gi, ".docs-plus/config.local.toml"), 1, "{gi}");
    }

    #[test]
    fn init_outside_git_repo() {
        // 前提: git のリポジトリではないフォルダ
        let sb = Sandbox::plain_dir();

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: 終了コード 2 で「git のリポジトリではありません」と表示され、`.docs-plus/` も `.gitignore` も作られない
        let msg = format!("stdout:\n{}\nstderr:\n{}", r.stdout, r.stderr);
        assert_eq!(r.code, Some(2), "{msg}");
        assert!(r.stderr.contains("git のリポジトリではありません"), "{msg}");
        assert!(!sb.work.join(".docs-plus").exists(), "{msg}");
        assert!(!sb.work.join(".gitignore").exists(), "{msg}");
    }

    #[test]
    fn warns_when_broad_gitignore_blocks_config_toml() {
        // 前提: `.gitignore` に `.docs-plus/` のような広いルールがあり、設定ファイルがすでにある
        let sb = Sandbox::repo("main");
        sb.write("documents/a.md", "# a\n");
        sb.write(".gitignore", ".docs-plus/\n");
        sb.write(".docs-plus/config.toml", "[docs]\n");
        sb.commit("init");

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: 終了コード 0 で、config.toml が無視されるという警告が出る（ファイルは書き換えない）
        let msg = format!("stdout:\n{}\nstderr:\n{}", r.stdout, r.stderr);
        assert_eq!(r.code, Some(0), "{msg}");
        assert!(
            r.stdout
                .contains("注意: .docs-plus/config.toml が git に無視されます"),
            "{msg}"
        );
        assert!(
            !r.stdout
                .contains("config.local.toml が git に無視されません"),
            "{msg}"
        );
    }

    #[test]
    fn no_warning_for_plain_gitignore() {
        // 前提: 普通のリポジトリ
        let sb = Sandbox::repo("main");
        sb.write("documents/a.md", "# a\n");
        sb.commit("init");

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: 警告は出ない
        let msg = format!("stdout:\n{}\nstderr:\n{}", r.stdout, r.stderr);
        assert_eq!(r.code, Some(0), "{msg}");
        assert!(!r.stdout.contains("注意:"), "{msg}");
    }

    #[test]
    fn warns_when_gitignore_negation_unignores_config_local_toml() {
        // 前提: `.gitignore` の後ろの行が `config.local.toml` の無視を打ち消している
        let sb = Sandbox::repo("main");
        sb.write("documents/a.md", "# a\n");
        sb.write(
            ".gitignore",
            ".docs-plus/config.local.toml\n!.docs-plus/config.local.toml\n",
        );
        sb.commit("init");

        // もし: `docs-plus init` を実行する（行はあるので足されない）
        let r = sb.docs_plus(&["init"]);

        // ならば: 無視されていないという警告が出る
        let msg = format!("stdout:\n{}\nstderr:\n{}", r.stdout, r.stderr);
        assert_eq!(r.code, Some(0), "{msg}");
        assert!(
            r.stdout
                .contains("config.local.toml が git に無視されません"),
            "{msg}"
        );
    }

    #[test]
    fn suggests_git_rm_cached_when_config_local_toml_is_committed() {
        // 前提: 導入前に誰かが `.docs-plus/config.local.toml` をコミットしている
        let sb = Sandbox::repo("main");
        sb.write("documents/a.md", "# a\n");
        sb.write(
            ".docs-plus/config.local.toml",
            "[user]\nname = \"someone\"\n",
        );
        sb.commit("init");

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: 終了コード 0 で、コミットから外す方法（ルートを指す git rm --cached :/...）を案内し、
        // コミットすると、ほかの人の手元からは pull で消えること、手で変えている人は pull が止まることも伝える。
        // .gitignore の行は足すので、.gitignore を確かめる警告は出ない
        let msg = format!("stdout:\n{}\nstderr:\n{}", r.stdout, r.stderr);
        assert_eq!(r.code, Some(0), "{msg}");
        assert!(
            r.stdout
                .contains("config.local.toml がすでにコミットされています"),
            "{msg}"
        );
        assert!(
            r.stdout
                .contains("git rm --cached :/.docs-plus/config.local.toml"),
            "{msg}"
        );
        assert!(
            r.stdout
                .contains("コミットすると、ほかの人の手元からは pull で消えます"),
            "{msg}"
        );
        assert!(
            r.stdout.contains("手で変えている人は pull が止まる"),
            "{msg}"
        );
        assert!(
            !r.stdout
                .contains("config.local.toml が git に無視されません"),
            "{msg}"
        );
    }

    #[test]
    fn git_rm_cached_hint_works_from_subfolder() {
        // 前提: 導入前に誰かが `.docs-plus/config.local.toml` をコミットしている。`documents/` フォルダがある
        let sb = Sandbox::repo("main");
        sb.write("documents/a.md", "# a\n");
        sb.write(
            ".docs-plus/config.local.toml",
            "[user]\nname = \"someone\"\n",
        );
        sb.commit("init");

        // もし: サブフォルダ `documents` を指して `docs-plus init` を実行する
        let r = sb.docs_plus(&["--repo", "documents", "init"]);

        // ならば: 終了コード 0 で、git rm --cached :/.docs-plus/config.local.toml を案内する。
        // 案内どおりに `documents` で打っても通り、コミットから外れる（手元のファイルは残る）
        let msg = format!("stdout:\n{}\nstderr:\n{}", r.stdout, r.stderr);
        assert_eq!(r.code, Some(0), "{msg}");
        assert!(
            r.stdout
                .contains("git rm --cached :/.docs-plus/config.local.toml"),
            "{msg}"
        );
        sb.git(&[
            "-C",
            "documents",
            "rm",
            "--cached",
            "-q",
            ":/.docs-plus/config.local.toml",
        ]);
        let tracked = sb.git(&["ls-files"]);
        assert!(
            !tracked.contains(".docs-plus/config.local.toml"),
            "{tracked}"
        );
        assert!(sb.read(".docs-plus/config.local.toml").is_some(), "{msg}");
    }

    #[test]
    fn invalid_dirs_warns_without_stopping_init() {
        // 前提: `.docs-plus/config.toml` の `dirs` にリポジトリの外を指す値が書いてある（構文は正しい）
        let sb = Sandbox::repo("main");
        sb.write("documents/a.md", "# a\n");
        sb.write(".docs-plus/config.toml", "[docs]\ndirs = [\"../x\"]\n");
        sb.commit("init");

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: 終了コード 0 で、status などが止まることを注意として表示する
        let msg = format!("stdout:\n{}\nstderr:\n{}", r.stdout, r.stderr);
        assert_eq!(r.code, Some(0), "{msg}");
        assert!(
            r.stdout
                .contains("直さないと、status や search などがこのエラーで止まります"),
            "{msg}"
        );
        let status = sb.docs_plus(&["status"]);
        assert_ne!(status.code, Some(0), "{msg}");
    }
}
