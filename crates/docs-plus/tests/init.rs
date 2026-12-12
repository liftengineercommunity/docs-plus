//! `docs-plus init` の振る舞い。issue のシナリオをそのままテストにする。
mod common;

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
}
