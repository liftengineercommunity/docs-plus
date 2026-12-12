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

/// #19 init: 前提を確かめて案内する
mod 前提を確かめて案内する {
    use crate::common::Sandbox;

    fn msg(r: &crate::common::Run) -> String {
        format!("stdout:\n{}\nstderr:\n{}", r.stdout, r.stderr)
    }

    #[test]
    fn コミットが無い空のリポジトリで_init_する() {
        // 前提: `git init` しただけで、コミットが1つも無いリポジトリ
        let sb = Sandbox::repo("main");

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: エラーで終わらず、「コミットが無い」ことと初期コミットの手順が表示される
        let m = msg(&r);
        assert_eq!(r.code, Some(0), "{m}");
        for want in [
            "コミットがありません",
            "初期コミットを作る手順",
            "git commit",
            "origin がありません",
        ] {
            assert!(r.stdout.contains(want), "{want} が無い\n{m}");
        }
        assert!(sb.read(".docs-plus/config.toml").is_some(), "{m}");
    }

    #[test]
    fn origin_が無いリポジトリで_init_する() {
        // 前提: コミットはあるが、`origin` が登録されていないリポジトリ
        let sb = Sandbox::repo("main");
        sb.write("README.md", "# r\n");
        sb.commit("init");

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: 「origin が無い」ことと追加の手順が表示される
        let m = msg(&r);
        assert_eq!(r.code, Some(0), "{m}");
        for want in [
            "[済] コミットがあります",
            "origin がありません",
            "git remote add origin",
        ] {
            assert!(r.stdout.contains(want), "{want} が無い\n{m}");
        }
    }

    #[test]
    fn 前提が済んだリポジトリで_init_する() {
        // 前提: コミットも公開ブランチも `origin` もあるリポジトリ
        let sb = Sandbox::repo("main");
        sb.write("README.md", "# r\n");
        sb.commit("init");
        sb.add_origin("main");

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: 前提が済んでいると表示され、ブランチ保護で `.docs-plus/analytics/` への push を許す設定が要る、という案内も表示される
        let m = msg(&r);
        assert_eq!(r.code, Some(0), "{m}");
        for want in [
            "前提は済んでいます",
            "ブランチ保護",
            ".docs-plus/analytics/",
        ] {
            assert!(r.stdout.contains(want), "{want} が無い\n{m}");
        }
        assert!(!r.stdout.contains("[未]"), "{m}");
    }

    #[test]
    fn 設定ファイルを読めないリポジトリで_init_する() {
        // 前提: コミットも `origin` もあるが、`config.toml` に知らないキー（`dirz`）があって `Config::load` が失敗するリポジトリ
        let sb = Sandbox::repo("main");
        sb.write("README.md", "# r\n");
        let broken = "[docs]\ndirz = []\n";
        sb.write(".docs-plus/config.toml", broken);
        sb.commit("init");
        sb.add_origin("main");

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: エラーで終わらず、「設定ファイルを読めない」ことと、ほかの前提の結果が表示される。`config.toml` は変わらない
        let m = msg(&r);
        assert_eq!(r.code, Some(0), "{m}");
        for want in [
            "設定の読み込みに失敗しました",
            "dirz",
            "[済] コミットがあります",
            "[済] origin があります",
        ] {
            assert!(r.stdout.contains(want), "{want} が無い\n{m}");
        }
        assert!(!r.stdout.contains("前提は済んでいます"), "{m}");
        assert_eq!(
            sb.read(".docs-plus/config.toml").as_deref(),
            Some(broken),
            "{m}"
        );
    }

    #[test]
    fn リポジトリの外で_init_すると始め方が案内される() {
        // 前提: git のリポジトリではないフォルダ
        let sb = Sandbox::plain_dir();

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: 終了コード 2 で「git のリポジトリではありません」と、始め方（`git init -b main`）が表示される。何も作られない
        let m = msg(&r);
        assert_eq!(r.code, Some(2), "{m}");
        assert!(r.stderr.contains("git のリポジトリではありません"), "{m}");
        assert!(r.stderr.contains("git init -b main"), "{m}");
        assert!(!sb.work.join(".docs-plus").exists(), "{m}");
        assert!(!sb.work.join(".gitignore").exists(), "{m}");
    }

    #[test]
    fn 公開ブランチが_origin_に無いリポジトリで_init_すると_push_を案内する() {
        // 前提: ローカルに公開ブランチ（main）があり origin もあるが、main は origin に push されていない
        let sb = Sandbox::repo("main");
        sb.write("README.md", "# r\n");
        sb.commit("init");
        sb.add_origin("main");
        sb.git(&["branch", "release"]);
        sb.write(
            ".docs-plus/config.toml",
            "[docs]\npublic_branch = \"release\"\n",
        );

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: 「前提は済んでいます」とは出ず、origin に無いことと `git push -u origin release` が表示される
        let m = msg(&r);
        assert_eq!(r.code, Some(0), "{m}");
        assert!(!r.stdout.contains("前提は済んでいます"), "{m}");
        for want in [
            "[未] 公開ブランチ release はローカルにありますが、origin/release がありません",
            "最後に fetch した時点",
            "git push -u origin release",
        ] {
            assert!(r.stdout.contains(want), "{want} が無い\n{m}");
        }
    }

    #[test]
    fn 公開ブランチが_origin_にだけあるリポジトリで_sync_の案内どおりにローカルへ作れる() {
        // 前提: 公開ブランチ（release）が origin にだけあり、ローカルに無い
        let sb = Sandbox::repo("main");
        sb.write("README.md", "# r\n");
        sb.commit("init");
        sb.add_origin("main");
        sb.git(&["push", "-q", "origin", "HEAD:release"]);
        sb.git(&["fetch", "-q", "origin"]);
        sb.write(
            ".docs-plus/config.toml",
            "[docs]\npublic_branch = \"release\"\n",
        );

        // もし: `docs-plus init` を実行し、案内された `docs-plus sync` を実行する
        let r = sb.docs_plus(&["init"]);
        let m = msg(&r);
        assert!(
            r.stdout
                .contains("ローカルにありません（origin/release はあります）"),
            "{m}"
        );
        assert!(r.stdout.contains("docs-plus sync"), "{m}");
        assert!(sb.git(&["branch", "--list", "release"]).is_empty());
        let s = sb.docs_plus(&["sync"]);

        // ならば: sync でローカルの release ができ、もう一度 init すると前提が済んでいる
        assert_eq!(s.code, Some(0), "{}", msg(&s));
        assert!(!sb.git(&["branch", "--list", "release"]).is_empty());
        let again = sb.docs_plus(&["init"]);
        assert!(
            again.stdout.contains("前提は済んでいます"),
            "{}",
            msg(&again)
        );
    }

    #[test]
    fn 設定が壊れていても_読める範囲の公開ブランチで確かめて_実際のエラーを表示する() {
        // 前提: config.toml に知らないキーがあり、config.local.toml の public_branch が release。release は origin にもローカルにもある
        let sb = Sandbox::repo("main");
        sb.write("README.md", "# r\n");
        sb.commit("init");
        sb.add_origin("main");
        sb.git(&["push", "-q", "origin", "HEAD:release"]);
        sb.git(&["fetch", "-q", "origin"]);
        sb.git(&["branch", "release"]);
        sb.write(
            ".docs-plus/config.toml",
            "[docs]\ndirz = []\npublic_branch = \"main\"\n",
        );
        sb.write(
            ".docs-plus/config.local.toml",
            "[docs]\npublic_branch = \"release\"\n",
        );

        // もし: `docs-plus init` を実行する
        let r = sb.docs_plus(&["init"]);

        // ならば: config.local.toml の値（release）で確かめたと表示され、読み込みエラーの文（dirz）がそのまま出る
        let m = msg(&r);
        assert_eq!(r.code, Some(0), "{m}");
        for want in [
            "確かめる公開ブランチ: release（.docs-plus/config.local.toml の public_branch）",
            "[済] 公開ブランチ release があります",
            "設定の読み込みに失敗しました",
            "dirz",
        ] {
            assert!(r.stdout.contains(want), "{want} が無い\n{m}");
        }
        assert!(!r.stdout.contains("設定ファイルを読めません"), "{m}");
    }

    #[test]
    fn repo_を指定してリポジトリの外を指すと_パスの確認を案内する() {
        // 前提: git のリポジトリではないフォルダ
        let sb = Sandbox::plain_dir();

        // もし: `docs-plus --repo <そのフォルダ> init` を実行する
        let path = sb.work.to_str().unwrap().to_string();
        let r = sb.docs_plus(&["--repo", &path, "init"]);

        // ならば: 終了コード 2 で「git のリポジトリではありません」と --repo のパスの確認が表示され、`git init` は勧めない
        let m = msg(&r);
        assert_eq!(r.code, Some(2), "{m}");
        assert!(r.stderr.contains("git のリポジトリではありません"), "{m}");
        assert!(r.stderr.contains("--repo で指定したパスを確かめて"), "{m}");
        assert!(!r.stderr.contains("git init"), "{m}");
        assert!(!sb.work.join(".docs-plus").exists(), "{m}");
    }

    #[test]
    fn 初期コミットの手順は今あるファイルと今のブランチに合わせる() {
        // 前提: 公開ブランチ名（main）と同じ名前のブランチで、コミットが無い
        let same = Sandbox::repo("main");
        let r = same.docs_plus(&["init"]);
        let m = msg(&r);
        // ならば: `git add` に .gitignore と config.toml が並び、`git branch -M` は出ない
        assert!(
            r.stdout
                .contains("git add .gitignore .docs-plus/config.toml"),
            "{m}"
        );
        assert!(!r.stdout.contains("git branch -M"), "{m}");

        // 前提: 別の名前（master）のブランチで、コミットが無い
        let other = Sandbox::repo("master");
        let r = other.docs_plus(&["init"]);
        // ならば: 公開ブランチ（main）に直す `git branch -M main` が出る
        assert!(r.stdout.contains("git branch -M main"), "{}", msg(&r));
    }
}
