//! 文書パスの検証と、本文からの章の取り出し（docs- の docs.rs・audit.rs の一部から移植）。
//!
//! 文書の ID は「文書フォルダからの相対パス」（例: `ops/oncall.md`）。パスは AI の入力なので、
//! 検証はプロンプトインジェクション対策も兼ねる（SPEC 5.8）。

use std::path::{Component, Path, PathBuf};

use crate::error::{Error, Result};

/// 文書パスの検証: 文書フォルダからの相対パスで、`.md` で終わり、外に出ないこと。
/// `.` で始まるフォルダ・ファイル（`.git`・`.docs-plus` など）は文書にしない。
pub fn validate_doc_path(path: &str) -> Result<()> {
    let bad = |why: &str| {
        Err(Error::invalid(format!(
            "文書パスが不正です（{why}）: {path}"
        )))
    };
    let p = Path::new(path);
    if path.is_empty() || p.is_absolute() || path.contains('\\') || path.starts_with('/') {
        return bad("文書フォルダからの相対パスにしてください");
    }
    if p.components().any(|c| !matches!(c, Component::Normal(_))) {
        return bad("`..` や `.` は使えません");
    }
    if !path.to_lowercase().ends_with(".md") {
        return bad(".md で終わる必要があります");
    }
    if path.split('/').any(|seg| seg.starts_with('.')) {
        return bad("`.` で始まるフォルダ・ファイルは文書にできません");
    }
    if path.chars().any(|c| c.is_control()) {
        return bad("制御文字は使えません");
    }
    Ok(())
}

/// 書き込む（add・update）文書パスの検証: [`validate_doc_path`] に加え、Windows で使えない名前で
/// ないこと（区切りが予約名でない・`< > : " | ? *` を含まない・区切りが `.` か空白で終わらない）。
/// git for Windows はこうしたパスを index に入れられず（`Invalid path`）、ほかの OS で書いて main に
/// マージされると、Windows のメンバーが main を取り出せなくなる（#68）。範囲は git for Windows の
/// `git update-index` が拒むものに、Microsoft の文書が予約名とする `COM0` と上付き数字の `¹²³` を
/// 足したもの（[`is_windows_reserved_part`]。`\` と制御文字は [`validate_doc_path`] が既に断る）。
/// 読み取りと delete には掛けない（既にある文書を読めない・消せない状態にしないため）。
/// update には [`validate_updatable_doc_path`] を使う。
pub fn validate_writable_doc_path(path: &str) -> Result<()> {
    validate_writable_doc_path_with_hint(path, "")
}

/// update する文書パスの検証: [`validate_writable_doc_path`] と同じものを断る。ほかの OS で
/// 書かれた既にある文書は、このパスのままでは直せないので、断る理由に「delete して別のパスで
/// add し直す」案内を足す（[`validate_doc_path`] が断るものには足さない）。
pub fn validate_updatable_doc_path(path: &str) -> Result<()> {
    validate_writable_doc_path_with_hint(path, UPDATE_HINT)
}

/// update で、書き込み用の検証だけで断るときに足す案内。
const UPDATE_HINT: &str = "。既にある文書なら、このパスのままでは update できないので、\
                           delete してから、別のパスで add し直してください";

fn validate_writable_doc_path_with_hint(path: &str, hint: &str) -> Result<()> {
    let bad = |why: String| {
        Err(Error::invalid(format!(
            "文書パスが不正です（{why}{hint}）: {path}"
        )))
    };
    // `/`・`\` で始まるパスと Windows のドライブ付きパス（`C:/...`・`C:\...`）は、どの OS でも案内なし
    // （delete もできないパスなので update の案内は付けない）で「相対パスに」と断る。`Path::is_absolute`
    // は OS ごとに結果が違うので使わない。`:` や `?` の検査より先に断るのは、先にその理由で断ると、
    // 取り除いて送り直しても「相対パスに」で 2 回目に断られ（`C:/x/a.md` は `C/x/a.md` に直される）、
    // AI が送り直しを重ねるため
    if matches!(path.as_bytes(), [b'/' | b'\\', ..])
        || matches!(path.as_bytes(), [d, b':', b'/' | b'\\', ..] if d.is_ascii_alphabetic())
    {
        return Err(Error::invalid(format!(
            "文書パスが不正です（文書フォルダからの相対パスにしてください）: {path}"
        )));
    }
    // validate_doc_path より先に見る。Windows では `a:b.md` を Path がドライブ名付きと読むので、
    // 後にすると「`..` や `.` は使えません」という的外れな理由で断ることになる
    if let Some(c) = path.chars().find(|c| WINDOWS_INVALID_CHARS.contains(c)) {
        return bad(format!(
            "`{c}` は Windows で使えない文字なので、フォルダ名・ファイル名に使えません。\
             < > : \" | ? * を含まない名前にしてください"
        ));
    }
    validate_doc_path(path)?;
    for seg in path.split('/') {
        if is_windows_reserved_part(seg) {
            return bad(format!(
                "`{seg}` は Windows の予約名なので、フォルダ名・ファイル名に使えません。\
                 CON・PRN・AUX・NUL・COM0〜COM9・COM¹〜COM³・LPT0〜LPT9・LPT¹〜LPT³・\
                 CONIN$・CONOUT$ は、\
                 大文字小文字や `.` より後ろに関係なく使えないので、名前を変えてください"
            ));
        }
        if seg.ends_with(['.', ' ']) {
            return bad(format!(
                "`{seg}` のように `.` か空白で終わる名前は Windows で使えないので、\
                 フォルダ名・ファイル名の最後の `.` と空白を取ってください"
            ));
        }
    }
    Ok(())
}

/// Windows のフォルダ名・ファイル名に使えない文字のうち、`\` と制御文字を除いたもの。文書パスの
/// 検証（[`validate_writable_doc_path`]）と文書フォルダの検証（`config.rs` の `clean_dir`）が使う。
/// `\` と制御文字は、どちらの呼び出し側も別の検査で断るので含めない。
pub(crate) const WINDOWS_INVALID_CHARS: [char; 7] = ['<', '>', ':', '"', '|', '?', '*'];

/// パスの区切り 1 つが、Windows の予約名か。文書パスの検証と文書フォルダの検証（`config.rs` の
/// `clean_dir`）が使う。最初の `.` より前から後ろの空白を落としたものが
/// `CON`・`PRN`・`AUX`・`NUL`・`COM0`〜`COM9`・`COM¹`〜`COM³`・`LPT0`〜`LPT9`・`LPT¹`〜`LPT³`・
/// `CONIN$`・`CONOUT$` のどれかなら真（大文字小文字は問わない）。Windows は名前の後ろの空白を無視する
/// ので、`con .md` の `con ` も当たる。範囲は git for Windows が拒む名前に、Microsoft の文書が
/// 予約名とする `COM0` と上付き数字の `¹²³` を足したもの（git 2.55.0.windows.5 はこれらを index に
/// 入れるが、Windows 11 でも `com¹/a.md` のようなフォルダは checkout で作れない）。ref 名の区切りに
/// 使う #66 の判定に、これらと `CONIN$`・`CONOUT$` を足したもの（ref 名の区切りには
/// `escape_ref_part` が ASCII の英数字と `.` `_` `-` しか残さないので、ref 名で #66 の判定と
/// 結果が変わるのは `COM0` だけ）。
pub(crate) fn is_windows_reserved_part(part: &str) -> bool {
    let base = part.split('.').next().unwrap_or_default();
    // ¹ ² ³ は UTF-8 で C2 B9・C2 B2・C2 B3
    matches!(
        base.trim_end_matches(' ').to_ascii_uppercase().as_bytes(),
        b"CON"
            | b"PRN"
            | b"AUX"
            | b"NUL"
            | b"CONIN$"
            | b"CONOUT$"
            | [b'C', b'O', b'M', b'0'..=b'9']
            | [b'L', b'P', b'T', b'0'..=b'9']
            | [b'C', b'O', b'M', 0xC2, 0xB9 | 0xB2 | 0xB3]
            | [b'L', b'P', b'T', 0xC2, 0xB9 | 0xB2 | 0xB3]
    )
}

/// 本文から、見出し `name` の節（次の同じか上の階層の見出しの前まで）を取り出す。
pub fn extract_section(body: &str, name: &str) -> Option<String> {
    let want = name.trim().trim_start_matches('#').trim().to_lowercase();
    let heading = |line: &str| -> Option<(usize, String)> {
        let level = line.chars().take_while(|c| *c == '#').count();
        if level == 0 || level > 6 || !line[level..].starts_with(' ') {
            return None;
        }
        Some((
            level,
            line[level..]
                .trim()
                .trim_end_matches('#')
                .trim()
                .to_lowercase(),
        ))
    };
    let lines: Vec<&str> = body.lines().collect();
    let mut in_code = false;
    let mut start: Option<(usize, usize)> = None;
    for (i, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        let Some((level, text)) = heading(line) else {
            continue;
        };
        match start {
            None if text == want => start = Some((i, level)),
            Some((s, l)) if level <= l => return Some(lines[s..i].join("\n")),
            _ => {}
        }
    }
    start.map(|(s, _)| lines[s..].join("\n"))
}

/// 文書 `from` の中のリンク先 `target` を、文書フォルダからの相対パスにする。外に出るなら None。
/// `/` で始まるリンクは文書フォルダの直下から数える。
pub fn resolve_link(from: &str, target: &str) -> Option<String> {
    let base: PathBuf = if let Some(abs) = target.strip_prefix('/') {
        PathBuf::from(abs)
    } else {
        Path::new(from)
            .parent()
            .unwrap_or(Path::new(""))
            .join(target)
    };
    let mut parts: Vec<String> = Vec::new();
    for c in base.components() {
        match c {
            Component::Normal(p) => parts.push(p.to_string_lossy().into_owned()),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// パスが `folder` 以下にあるか（`folder` は前後の `/` を無視する。空なら常に true）。
pub fn in_folder(path: &str, folder: &str) -> bool {
    let folder = folder.trim_matches('/');
    folder.is_empty()
        || path
            .strip_prefix(folder)
            .is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_paths() {
        assert!(validate_doc_path("ops/oncall.md").is_ok());
        assert!(validate_doc_path("決済/エラー.md").is_ok());
        for bad in [
            "",
            "/etc/passwd.md",
            "../x.md",
            "a/../../x.md",
            "a/./x.md",
            "x.txt",
            ".docs-plus/decisions/a.md",
            "a/.git/x.md",
            "a\\b.md",
        ] {
            assert!(validate_doc_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn writable_paths_reject_windows_reserved_names() {
        for bad in [
            "aux.v2.md",
            "con/a.md",
            "ops/nul.md",
            "con.md",
            "CON.md",
            "Prn.md",
            "a/Aux/b.md",
            "com1.md",
            "COM9.md",
            "lpt0.md",
            "LPT9.x.md",
            "nul.md.md",
            "con .md",
            "con  /a.md",
            "CONIN$.md",
            "conin$.md",
            "CONOUT$.md",
            "conout$/a.md",
            "a/CONIN$.v2.md",
            "CONIN$ .md",
            // Microsoft の文書が予約名とする COM0 と上付き数字の ¹²³（Windows 11 でも、
            // `com¹/a.md` のようなフォルダは checkout で作れない）
            "com0.md",
            "COM0/a.md",
            "com\u{b9}.md",
            "COM\u{b2}.md",
            "com\u{b3}.x.md",
            "lpt\u{b9}.md",
            "LPT\u{b2}/a.md",
            "com\u{b9}/a.md",
            "lpt\u{b3} .md",
        ] {
            let e = validate_writable_doc_path(bad).unwrap_err();
            assert_eq!(e.code, crate::error::Code::InvalidArgument, "{bad}");
            assert!(e.message.contains("Windows の予約名"), "{bad}: {e}");
            // 読み取り・delete の検証では通す（既にある文書を読めない・消せないようにしない）
            assert!(validate_doc_path(bad).is_ok(), "{bad}");
        }
        // git for Windows が受け付ける近い名前は書ける
        for ok in [
            "ops/oncall.md",
            "COM10.md",
            "lpt10.md",
            "com.md",
            "console.md",
            "conx/a.md",
            "con_.md",
            "con-a.md",
            "aux_.v2.md",
            "a.con.md",
            " con.md",
            "com\u{b9}0.md",
            "com\u{b4}.md",
            "決済/con決済.md",
            "conin.md",
            "conin$x.md",
            "con$.md",
            "x.conin$.md",
            "con x.md",
        ] {
            assert!(validate_writable_doc_path(ok).is_ok(), "{ok}");
        }
        // 予約名でなくても、ほかの不正は今までどおり断る
        assert!(validate_writable_doc_path("../x.md").is_err());
        assert!(validate_writable_doc_path("x.txt").is_err());
    }

    #[test]
    fn writable_paths_reject_characters_and_trailing_dots_invalid_on_windows() {
        // Windows で使えない文字（`\` と制御文字は validate_doc_path が既に断る）
        for bad in [
            "a:b.md",
            "x/a:b.md",
            "C:x.md",
            "con:x.md",
            "a/b:c/d.md",
            "a\"b.md",
            "a<b.md",
            "a>b.md",
            "a|b.md",
            "a?b.md",
            "a*b.md",
        ] {
            let e = validate_writable_doc_path(bad).unwrap_err();
            assert_eq!(e.code, crate::error::Code::InvalidArgument, "{bad}");
            assert!(e.message.contains("Windows で使えない文字"), "{bad}: {e}");
            // `a:b.md`・`C:x.md` は、Windows では validate_doc_path もドライブ名付きとして断る
            if !matches!(bad, "a:b.md" | "C:x.md") {
                assert!(validate_doc_path(bad).is_ok(), "{bad}");
            }
        }
        // ドライブ付きの絶対パスは、どの OS でも `:` より先に「相対パスに」と案内する
        for abs in ["C:/x/a.md", "c:/docs/ops/a.md", "C:\\x\\a.md", "Z:/a.md"] {
            let e = validate_writable_doc_path(abs).unwrap_err();
            assert!(
                e.message.contains("文書フォルダからの相対パス"),
                "{abs}: {e}"
            );
        }
        // ドライブ付きでない `:` は使えない文字として断る（`C:x.md` はドライブ相対）
        for bad in ["C:x.md", "a:b.md", "dir/C:/a.md", "1:/a.md"] {
            let e = validate_writable_doc_path(bad).unwrap_err();
            assert!(e.message.contains("Windows で使えない文字"), "{bad}: {e}");
        }
        // `/`・`\` で始まる絶対パスは、`:` `?` を含んでいても、add でも update でも、どの OS でも
        // 「相対パスに」で断り、delete は勧めない
        for abs in [
            "/tmp/a:b.md",
            "/tmp/a?b.md",
            "\\tmp\\a:b.md",
            "C:\\x\\a.md",
            "C:/x/a.md",
            "C:/x/a:b.md",
        ] {
            for e in [
                validate_writable_doc_path(abs).unwrap_err(),
                validate_updatable_doc_path(abs).unwrap_err(),
            ] {
                assert!(
                    e.message.contains("文書フォルダからの相対パス"),
                    "{abs}: {e}"
                );
                assert!(!e.message.contains("delete"), "{abs}: {e}");
                assert!(!e.message.contains("Windows で使えない"), "{abs}: {e}");
            }
        }
        // `.` か空白で終わる区切り（最後の区切りは `.md` で終わるので、フォルダ名だけが当たる）
        for bad in [
            "a./b.md",
            "a /b.md",
            "a../b.md",
            "a.. /b.md",
            "a.b. /c.md",
            "a.md./b.md",
            "a/ /b.md",
            "決済./a.md",
            "決済 /a.md",
            "a /b c.md",
        ] {
            let e = validate_writable_doc_path(bad).unwrap_err();
            assert_eq!(e.code, crate::error::Code::InvalidArgument, "{bad}");
            assert!(e.message.contains("で終わる名前は Windows"), "{bad}: {e}");
            assert!(validate_doc_path(bad).is_ok(), "{bad}");
        }
        // git for Windows が受け付けるもの
        for ok in [
            "a .x/b.md",
            "a.b/c.md",
            "a/ b.md",
            "a b/c.md",
            "a\u{3000}/b.md",
            "a\u{a0}/b.md",
            "\u{ff41}\u{ff1a}\u{ff42}.md",
            "a\u{ff0a}b.md",
            "a#b.md",
            "a%b.md",
            "a,b.md",
            "a;b.md",
            "a[b].md",
            "a{b}.md",
            "a'b.md",
            "a!b.md",
            "a&b.md",
            "a~b.md",
            "a$b.md",
        ] {
            assert!(validate_writable_doc_path(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn windows_reserved_parts_are_detected() {
        for s in [
            "con",
            "CON",
            "Prn",
            "aux",
            "nul",
            "com1",
            "COM9",
            "lpt0",
            "lpt9",
            "aux.team",
            "Aux.Team",
            "nul.v2-abc123",
            "CONIN$",
            "conin$",
            "CONOUT$",
            "Conout$.v2",
            // 名前の後ろの空白は Windows が無視するので、落としてから比べる
            "con ",
            "con .md",
            "CON  .v2",
            "conin$ ",
            // Microsoft の文書が予約名とする COM0 と上付き数字の ¹²³
            "com0",
            "COM0.md",
            "lpt0",
            "com\u{b9}",
            "COM\u{b2}.md",
            "com\u{b3}",
            "lpt\u{b9}",
            "LPT\u{b2}",
            "lpt\u{b3}.x",
        ] {
            assert!(is_windows_reserved_part(s), "{s}");
        }
        for s in [
            "",
            " con",
            "con x",
            "com\u{b9}0",
            "com\u{b4}",
            "lpt\u{b0}",
            "COM10",
            "lpt10",
            "com",
            "lpt",
            "conx",
            "console",
            "con_",
            "con-abc123",
            "aux_.team",
            "user",
            ".con",
            "conin",
            "conin$x",
            "conout",
            "con$",
        ] {
            assert!(!is_windows_reserved_part(s), "{s}");
        }
    }

    #[test]
    fn extracts_sections() {
        let body =
            "# 全体\n前置き\n## 手順\n1. a\n### 細かい\nb\n## 注意\nc\n```\n## コード内\n```\n";
        assert_eq!(
            extract_section(body, "手順").unwrap(),
            "## 手順\n1. a\n### 細かい\nb"
        );
        assert_eq!(
            extract_section(body, "## 注意").unwrap(),
            "## 注意\nc\n```\n## コード内\n```"
        );
        assert!(extract_section(body, "コード内").is_none());
        assert!(extract_section(body, "無い").is_none());
    }

    #[test]
    fn resolves_links() {
        assert_eq!(
            resolve_link("ops/a.md", "b.md").as_deref(),
            Some("ops/b.md")
        );
        assert_eq!(
            resolve_link("ops/a.md", "../spec/c.md").as_deref(),
            Some("spec/c.md")
        );
        assert_eq!(
            resolve_link("ops/a.md", "/spec/c.md").as_deref(),
            Some("spec/c.md")
        );
        assert_eq!(resolve_link("a.md", "../../x.md"), None);
    }

    #[test]
    fn folder_filter() {
        assert!(in_folder("ops/a.md", "ops"));
        assert!(in_folder("ops/a.md", "/ops/"));
        assert!(!in_folder("opsx/a.md", "ops"));
        assert!(in_folder("a.md", ""));
    }
}
