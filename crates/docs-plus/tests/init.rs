//! `docs-plus init` の振る舞い。issue のシナリオをそのままテストにする。
mod common;

#[test]
fn init_prints_mcp_registration_examples() {
    let sb = common::Sandbox::repo("main");
    sb.write("documents/a.md", "# a\n");
    sb.commit("init");

    for config_message in ["作りました:", "すでにあります"] {
        let output = sb.docs_plus(&["init"]);
        assert_eq!(output.code, Some(0), "{}", output.stderr);

        let (files, examples) = output.stdout.split_once("MCP を登録する").unwrap();
        assert!(files.contains(config_message));
        assert!(examples.contains("claude mcp add docs-plus -- docs-plus mcp\n"));
        assert!(examples.contains("docs-plus mcp --repo /path/to/repo"));
        let (_, examples) = examples.split_once(".mcp.json の設定例\n\n").unwrap();
        let (json, _) = examples.split_once("\n\n").unwrap();
        let json: serde_json::Value = serde_json::from_str(json).unwrap();
        let server = &json["mcpServers"]["docs-plus"];
        assert_eq!(server["command"], "docs-plus");
        assert_eq!(server["args"], serde_json::json!(["mcp"]));
        assert!(!sb.work.join(".mcp.json").exists());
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
        assert!(output.stdout.contains(config_message));

        let (_, workflow_yaml) = output
            .stdout
            .split_once(".github/workflows/docs-plus-audit.yml に置いてください。\n\n")
            .unwrap();
        let workflow: serde_json::Value = serde_saphyr::from_str(workflow_yaml).unwrap();
        assert!(workflow["on"].get("pull_request").is_some());
        assert_eq!(workflow["env"]["DOCS_PLUS_INSTALL"], "build");
        let audit = &workflow["jobs"]["audit"];
        let runner = audit["runs-on"].as_str().unwrap();
        assert!(runner.contains("github.event.repository.private"));
        assert!(
            runner.contains("github.event.pull_request.head.repo.full_name == github.repository")
        );
        assert!(runner.contains("vars.DOCS_PLUS_SELF_HOSTED == 'true'"));
        assert!(runner.contains(r#"["self-hosted", "linux", "x64", "docs-plus-audit"]"#));
        assert!(runner.contains("'ubuntu-latest'"));
        let steps = audit["steps"].as_array().unwrap();
        assert_eq!(steps[0]["with"]["fetch-depth"], 0);
        let install = steps[1]["run"].as_str().unwrap();
        assert!(install.contains("case \"$DOCS_PLUS_INSTALL\" in"));
        assert!(install.contains("cargo +stable install --git"));
        assert!(install.contains("--root \"$install_root\""));
        assert!(install.contains("/releases/$release/$DOCS_PLUS_ASSET"));
        assert!(install.contains(">> \"$GITHUB_PATH\""));
        assert_eq!(steps[2]["run"], "docs-plus audit");
        assert!(
            !sandbox
                .work
                .join(".github/workflows/docs-plus-audit.yml")
                .exists()
        );
    }
}

/// #16 init: 設定ファイルを作る
mod 設定ファイルを作る {
    use crate::common::{Sandbox, count_lines};

    #[test]
    fn 設定ファイルが無いリポジトリで_init_する() {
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
    }

    #[test]
    fn すでに設定ファイルがあるリポジトリで_init_する() {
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
    fn git_のリポジトリの外で_init_する() {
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
    fn gitignore_が広いと_config_toml_がコミットできないので警告する() {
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
    fn 普通の_gitignore_なら警告しない() {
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
    fn gitignore_の否定で_config_local_toml_が無視されないと警告する() {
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
}
