//! CLI の読み取り（`docs+ get`）の lazy fetch で、検索の記録を main に push する。
//! push は別スレッドで行うので、CLI がすぐ終わっても、記録・ロック・push の結果が壊れないこと。

use std::path::Path;
use std::process::{Command, Output};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn docs_plus(repo: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_docs-plus"))
        .arg("--repo")
        .arg(repo)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap()
}

#[test]
fn cli_get_keeps_its_record_while_a_slow_push_runs() {
    // 前提: bare の origin と clone。文書が 2 つある
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("origin.git");
    let work = tmp.path().join("work");
    git(
        tmp.path(),
        &["init", "-q", "--bare", "-b", "main", "origin.git"],
    );
    git(tmp.path(), &["init", "-q", "-b", "main", "work"]);
    for (k, v) in [
        ("user.name", "Test User"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        git(&work, &["config", k, v]);
    }
    for (path, title) in [("ops/oncall.md", "当番"), ("ops/release.md", "リリース")] {
        let doc = work.join("documents").join(path);
        std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
        std::fs::write(&doc, format!("---\ntitle: {title}\n---\n本文\n")).unwrap();
    }
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "docs"]);
    git(
        &work,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&work, &["push", "-q", "origin", "main"]);
    git(&work, &["fetch", "-q", "origin"]);

    // 1 回目の get で記録を作る（送るものが無いので push はしない）
    let out = docs_plus(&work, &["get", "ops/oncall.md"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 状態 DB を消して、次の get で lazy fetch と push が走るようにする。push は pre-push フックで遅くする
    // （記録のロックの待ち 0.5 秒と、保留を書く待ち 10 秒を足したより長く）
    let state_dir = work.join(".git").join("docs-plus");
    for name in ["state.sqlite3", "state.sqlite3-wal", "state.sqlite3-shm"] {
        let _ = std::fs::remove_file(state_dir.join(name));
    }
    // 1 回目の get の push は「送るものが無かった」ことが試みとして保存される（#33。1 時間の判定はそこから数える）。
    // 1 時間たった状況にするため、保存した結果も消す
    let _ = std::fs::remove_file(state_dir.join("analytics-push.json"));
    let hook = work.join(".git").join("hooks").join("pre-push");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\nsleep 12\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // もし: 別の文書を get する
    let out = docs_plus(&work, &["get", "ops/release.md"]);

    // ならば: 結果が出て、記録が main に入る。2 回目の get の記録もローカルに残り、ロックのファイルは残らない
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("リリース"));
    let on_main = git(
        &origin,
        &["show", "main:.docs-plus/analytics/Test-User.json"],
    );
    assert!(on_main.contains("ops/oncall.md"), "{on_main}");
    let local = git(&work, &["show", "docs-plus-analytics:Test-User.json"]);
    assert!(local.contains("ops/release.md"), "{local}");
    assert!(!state_dir.join("write.lock").exists());
    let state = std::fs::read_to_string(state_dir.join("analytics-push.json")).unwrap();
    assert!(state.contains("\"ok\""), "{state}");
    assert!(
        !String::from_utf8_lossy(&out.stderr).contains("記録に失敗"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
