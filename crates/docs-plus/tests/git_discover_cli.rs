//! リポジトリを開けないときの表示（#79）。git が開けない理由ごとに、直し方が分かる文言になるか。
mod common;

use common::{Run, Sandbox};

fn describe(r: &Run) -> String {
    format!("stdout:\n{}\nstderr:\n{}", r.stdout, r.stderr)
}

#[test]
fn dubious_ownership_suggests_safe_directory() {
    // 前提: リポジトリの所有者が今のユーザーと違う（git のテスト用の変数で、所有者違いとして扱わせる）
    let sb = Sandbox::repo("main");

    for args in [&["status"][..], &["init"][..]] {
        // もし: docs-plus を実行する
        let r = sb.docs_plus_with_env(args, &[("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1")]);

        // ならば: 終了コード 2 で、safe.directory の追加を案内し、「リポジトリではない」とは言わない
        let msg = describe(&r);
        assert_eq!(r.code, Some(2), "{args:?}\n{msg}");
        // git の案内から取れたリポジトリのルートが入る（取れなかったときの代わりの文言は入らない）
        let root = sb.work.canonicalize().expect("canonicalize");
        let root = root.to_string_lossy();
        let root = root
            .strip_prefix(r"\\?\")
            .unwrap_or(&root)
            .replace('\\', "/");
        assert!(
            r.stderr.contains(&format!(
                "git config --global --add safe.directory \"{root}\""
            )),
            "{args:?}\nexpected root: {root}\n{msg}"
        );
        assert!(
            !r.stderr.contains("<リポジトリのルートのパス>"),
            "{args:?}\n{msg}"
        );
        assert!(
            !r.stderr.contains("git のリポジトリではありません"),
            "{args:?}\n{msg}"
        );
        assert!(!sb.work.join(".docs-plus").exists(), "{args:?}\n{msg}");
    }
}

#[test]
fn dubious_ownership_names_the_repository_root_not_the_start_folder() {
    // 前提: 所有者違いのリポジトリの、サブフォルダを --repo に指定する
    let sb = Sandbox::repo("main");
    sb.write("sub/.keep", "");
    let sub = sb.work.join("sub");

    // もし: docs-plus status --repo <サブフォルダ> を実行する
    let r = sb.docs_plus_with_env(
        &["status", "--repo", sub.to_str().expect("utf-8 path")],
        &[("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1")],
    );

    // ならば: 所有者が違うのはリポジトリのルートであって、指定したサブフォルダではないと読める
    let msg = describe(&r);
    assert_eq!(r.code, Some(2), "{msg}");
    assert!(
        !r.stderr.contains(&format!("{} は", sub.display())),
        "{msg}"
    );
    let root = sb.work.canonicalize().expect("canonicalize");
    let root = root.to_string_lossy();
    let root = root
        .strip_prefix(r"\\?\")
        .unwrap_or(&root)
        .replace('\\', "/");
    assert!(
        r.stderr.contains(&format!("{root} はフォルダの所有者が")),
        "expected root: {root}\n{msg}"
    );
}

#[test]
fn outside_repo_still_says_not_a_repository() {
    // 前提: git のリポジトリではないフォルダ
    let sb = Sandbox::plain_dir();

    // もし: docs-plus status を実行する
    let r = sb.docs_plus(&["status"]);

    // ならば: 今までどおり「git のリポジトリではありません」
    let msg = describe(&r);
    assert_eq!(r.code, Some(2), "{msg}");
    assert!(r.stderr.contains("git のリポジトリではありません"), "{msg}");
}

#[test]
fn broken_git_file_shows_the_reason_from_git() {
    // 前提: `.git` ファイルが、無いフォルダを指している（壊れた worktree など）
    let sb = Sandbox::plain_dir();
    sb.write(".git", "gitdir: ./missing-gitdir\n");

    // もし: docs-plus status を実行する
    let r = sb.docs_plus(&["status"]);

    // ならば: 「リポジトリではない」で片付けず、git の理由を 1 行にして伝える
    let msg = describe(&r);
    assert_eq!(r.code, Some(2), "{msg}");
    assert!(r.stderr.contains("git のリポジトリを開けません"), "{msg}");
    assert!(r.stderr.contains("not a git repository"), "{msg}");
    assert!(
        !r.stderr.contains("git のリポジトリではありません"),
        "{msg}"
    );
    assert_eq!(r.stderr.trim_end().lines().count(), 1, "{msg}");
}

#[test]
fn missing_repo_path_says_folder_not_found() {
    // 前提: --repo に、無いフォルダを指定する
    let sb = Sandbox::plain_dir();
    let missing = sb.work.join("no-such-folder");

    // もし: docs-plus status --repo <無いフォルダ> を実行する
    let r = sb.docs_plus(&["status", "--repo", missing.to_str().unwrap()]);

    // ならば: フォルダが無いことを伝える
    let msg = describe(&r);
    assert_eq!(r.code, Some(2), "{msg}");
    assert!(r.stderr.contains("フォルダが見つかりません"), "{msg}");
}

#[test]
fn file_as_repo_path_says_not_a_folder() {
    // 前提: --repo に、フォルダではなくファイルを指定する
    let sb = Sandbox::plain_dir();
    sb.write("note.txt", "x\n");
    let file = sb.work.join("note.txt");

    // もし: docs-plus status --repo <ファイル> を実行する
    let r = sb.docs_plus(&["status", "--repo", file.to_str().unwrap()]);

    // ならば: 「見つかりません」ではなく、フォルダではないことを伝える
    let msg = describe(&r);
    assert_eq!(r.code, Some(2), "{msg}");
    assert!(r.stderr.contains("フォルダではありません"), "{msg}");
    assert!(!r.stderr.contains("見つかりません"), "{msg}");
}
