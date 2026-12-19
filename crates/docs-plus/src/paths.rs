//! 文書パスの検証と、本文からの章の取り出し（docs- の docs.rs・audit.rs の一部から移植）。
//!
//! 文書の ID は「文書フォルダからの相対パス」（例: `ops/oncall.md`）。パスは AI の入力なので、
//! 検証はプロンプトインジェクション対策も兼ねる（SPEC 5.8）。

use crate::error::{Error, Result};

/// 文書パスの検証: 文書フォルダからの相対パスで、`.md` で終わり、外に出ないこと。
/// `.` で始まるフォルダ・ファイル（`.git`・`.docs-plus` など）は文書にしない。
///
/// 読み取り・delete と、frontmatter の related（既にある文書の update でも見直す）に掛かるので、
/// 既にある文書を読めない・更新できない状態にしないよう、断るものを増やさない。
pub fn validate_doc_path(path: &str) -> Result<()> {
    let bad = |why: &str| {
        Err(Error::invalid(format!(
            "文書パスが不正です（{why}）: {path}"
        )))
    };
    // `Path::is_absolute` は使わない。Windows の `Path` だけ `C:/x.md` を絶対パスと読み、ほかの OS では
    // `C:` というフォルダの下の文書と読むので、OS で通る・通らないが変わる（#75）。git のパスとしては
    // どちらも同じなので、`/` で始まるかだけを見る（書き込みは別に `C:/...` を断る）
    if path.is_empty() || path.contains('\\') || path.starts_with('/') {
        return bad("文書フォルダからの相対パスにしてください");
    }
    // `Path::components` ではなく区切りを文字列で見る。Windows の `Path` は `a:b.md` を
    // ドライブ名付き（`a:` + `b.md`）と読むので、「`..` や `.`」という的外れな理由で断ることになる
    if path.split('/').any(|seg| seg == ".." || seg == ".") {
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

/// 書き込む（add・update）文書パスの検証: [`validate_doc_path`] に加え、次のどれでもないこと。
/// - Windows で使えない名前（区切りが予約名・`< > : " | ? *` を含む・区切りが `.` か空白で終わる）。
///   git for Windows はこうしたパスを index に入れられず（`Invalid path`）、ほかの OS で書いて main に
///   マージされると、Windows のメンバーが main を取り出せなくなる（#68）。範囲は git for Windows の
///   `git update-index` が拒むものに、Microsoft の文書が予約名とする `COM0` と上付き数字の `¹²³` を
///   足したもの（[`is_windows_reserved_part`]。`\` と制御文字は [`validate_doc_path`] が既に断る）
/// - git が index に入れない名前（どの OS でも拒む空の区切りと `git~1`、macOS の git が拒む HFS+ の
///   `.git` の別名（`git fsck` が OS を問わず拒むので、書く側も OS を問わず断る）。[`is_dot_git_alias`]）。
///   add・update が git の生の `Invalid path` になる
///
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
    // で「相対パスに」と断る。update の「delete して add し直す」案内を付けないのは、`/`・`\` で始まるパスと
    // `C:\...` は delete もできないから。`C:/...` は `C:` というフォルダの下の文書として delete できるが、
    // そういう文書はまずできないので、OS やパスの形ごとに案内を変えない。`Path::is_absolute`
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
    if let Some(c) = path.chars().find(|c| WINDOWS_INVALID_CHARS.contains(c)) {
        return bad(format!(
            "`{c}` は Windows で使えない文字なので、フォルダ名・ファイル名に使えません。\
             < > : \" | ? * を含まない名前にしてください"
        ));
    }
    validate_doc_path(path)?;
    if path.split('/').any(str::is_empty) {
        return bad("`//` のような空のフォルダ名は使えません".to_string());
    }
    for seg in path.split('/') {
        if is_dot_git_alias(seg) {
            return bad(format!(
                "`{seg}` は git が `.git` とみなす名前（`.git` の別名）なので、フォルダ名・ファイル名に\
                 使えません。名前を変えてください"
            ));
        }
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

/// パスの区切り 1 つを、git が `.git` の別名とみなすか。範囲は git の `verify_path`
/// （`is_ntfs_dotgit`・`is_hfs_dotgit`）に合わせ、git 2.55.0.windows.5 と 2.43.0（Linux）で 1 つずつ確かめた。
/// - NTFS の名前: `.git` と短縮名 `git~1`。大文字小文字は問わず、`:` 以降（代替データストリーム）と、
///   末尾の `.` と空白は無視する。`core.protectNTFS` は git 2.24.1 から全 OS で既定オン
/// - HFS+ の名前: 無視される文字（[`HFS_IGNORABLE_CHARS`]）を除くと `.git` になる名前（`\u{200C}.git` など。
///   大文字小文字は問わない）。`core.protectHFS` は macOS で既定オンだが、`git fsck` は OS を問わず
///   `hasDotgit` とするので、受け取る側が fsck していると push が断られる。そのため OS を問わず断る
///
/// 見えない文字を先に除いてから `.git`・`git~1` の両方を判定する。git が受け付ける
/// `\u{200C}git~1` や `.git\u{200C}.` まで断るのは、こうした名前の文書・フォルダは要らないので、
/// 見逃すより断りすぎる向きに倒すため。
pub(crate) fn is_dot_git_alias(part: &str) -> bool {
    let visible: String = part
        .chars()
        .filter(|c| !HFS_IGNORABLE_CHARS.contains(c))
        .collect();
    let core = visible
        .split(':')
        .next()
        .unwrap_or(&visible)
        .trim_end_matches(['.', ' ']);
    core.eq_ignore_ascii_case(".git") || core.eq_ignore_ascii_case("git~1")
}

/// HFS+ がファイル名の比較で無視する文字（git の `next_hfs_char` と同じもの）。
const HFS_IGNORABLE_CHARS: [char; 16] = [
    '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}',
    '\u{202e}', '\u{206a}', '\u{206b}', '\u{206c}', '\u{206d}', '\u{206e}', '\u{206f}', '\u{feff}',
];

/// パスの区切り 1 つが、Windows の予約名か。文書パスの検証、文書フォルダの検証（`config.rs` の
/// `clean_dir`）、ref 名と記録のファイル名の区切り（`write.rs` の `avoid_windows_reserved`）が使う
/// （予約名の判定はここ 1 か所。#99）。最初の `.` より前から後ろの空白を落としたものが
/// `CON`・`PRN`・`AUX`・`NUL`・`COM0`〜`COM9`・`COM¹`〜`COM³`・`LPT0`〜`LPT9`・`LPT¹`〜`LPT³`・
/// `CONIN$`・`CONOUT$` のどれかなら真（大文字小文字は問わない）。Windows は名前の後ろの空白を無視する
/// ので、`con .md` の `con ` も当たる。範囲は git for Windows が拒む名前に、Microsoft の文書が
/// 予約名とする `COM0` と上付き数字の `¹²³` を足したもの（git 2.55.0.windows.5 はこれらを index に
/// 入れるが、Windows 11 でも `com¹/a.md` のようなフォルダは checkout で作れない）。ref 名の区切りには
/// `escape_ref_part` が ASCII の英数字と `.` `_` `-` しか残さないので、上付き数字と `CONIN$`・`CONOUT$`
/// は現れない（ref 名で、git for Windows が拒む名前より広く避けるのは `COM0` だけ）。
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
/// `/` で始まるリンクは文書フォルダの直下から数える（`//` で始まるものは None）。
///
/// 文書のパスは git のパス（区切りは `/`）なので、`Path` ではなく文字列を `/` で分けて扱う。
/// Windows の `Path` は `a:b.md` をドライブ名付きと読み、`\` も区切りにするので、OS で結果が
/// 変わる（#75）。空の区切りと `.` は飛ばし、`..` は 1 つ上に戻る。
pub fn resolve_link(from: &str, target: &str) -> Option<String> {
    let (dir, rest) = match target.strip_prefix('/') {
        Some(abs) if abs.starts_with('/') => return None,
        Some(abs) => ("", abs),
        None => (from.rsplit_once('/').map_or("", |(dir, _)| dir), target),
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in dir.split('/').chain(rest.split('/')) {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(seg),
        }
    }
    Some(parts.join("/"))
}

/// 文書のパスの、最後の区切りから最後の `.` より前（`ops/a.v2.md` なら `a.v2`）。title が無いときの
/// 代わりの名前に使う。`Path::file_stem` と同じ規則（`.` で始まり、ほかに `.` が無ければ全体）を、
/// 文字列を `/` で分けて当てる。Windows の `Path` は `a:b.md` をドライブ名付きと読み、`b` を返すので（#75）。
pub fn doc_stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rfind('.') {
        None | Some(0) => name,
        Some(i) => &name[..i],
    }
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
            // 読み取り・delete の検証では、どの OS でも通す（Windows でも `a:b.md`・`C:x.md` を
            // ドライブ名付きと読まない）
            assert!(validate_doc_path(bad).is_ok(), "{bad}");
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

    /// 弾く例は、Windows 11・git 2.55.0.windows.5 と Ubuntu・git 2.43.0 の
    /// `git update-index --add --cacheinfo` で確かめた（git はどの OS でも空の区切りを拒む）
    #[test]
    fn writable_paths_reject_empty_segments() {
        for bad in ["a//b.md", "a///b.md", "ops//a/b.md"] {
            let e = validate_writable_doc_path(bad).unwrap_err();
            assert_eq!(e.code, crate::error::Code::InvalidArgument, "{bad}");
            assert!(e.message.contains("空のフォルダ名"), "{bad}: {e}");
            // 読み取り・delete・related の検証では今までどおり通す
            assert!(validate_doc_path(bad).is_ok(), "{bad}");
        }
    }

    /// Windows でも `a:b.md` をドライブ名付きと読まず、正しい理由で断る
    #[test]
    fn drive_like_names_get_the_right_reason_on_every_os() {
        for name in ["a:b.md", "C:x.md", "ab:c.md", "x/C:/a.md", "ops/a:b.md"] {
            assert!(validate_doc_path(name).is_ok(), "{name}");
            let e = validate_writable_doc_path(name).unwrap_err();
            assert!(e.message.contains("Windows で使えない文字"), "{name}: {e}");
        }
        // 読み取りの検証はどの OS でも通る（git のパスとしては `C:` というフォルダの下の文書。
        // Windows の `Path::is_absolute` に引きずられない #75）。
        // 書き込みはドライブ付きパスを先に見るので、どの OS でも `:` ではなく「相対パスに」で断る（#73）
        for name in ["C:/x.md", "c:/a/b.md"] {
            assert!(validate_doc_path(name).is_ok(), "{name}");
            let e = validate_writable_doc_path(name).unwrap_err();
            assert!(e.message.contains("相対パスにしてください"), "{name}: {e}");
        }
        for (bad, why) in [
            ("../x.md", "`..` や `.`"),
            ("a/../x.md", "`..` や `.`"),
            ("./x.md", "`..` や `.`"),
            ("a/./x.md", "`..` や `.`"),
            ("a/..", "`..` や `.`"),
        ] {
            let e = validate_doc_path(bad).unwrap_err();
            assert!(e.message.contains(why), "{bad}: {e}");
        }
    }

    #[test]
    fn writable_paths_reject_names_git_treats_as_dot_git() {
        // `.git` の NTFS 短縮名（core.protectNTFS。git 2.24.1 から全 OS で既定オン）
        for bad in [
            "git~1/x.md",
            "GIT~1/x.md",
            "Git~1/x.md",
            "a/git~1/x.md",
            "git~1./x.md",
            "git~1 /x.md",
            "git~1. ./x.md",
        ] {
            let e = validate_writable_doc_path(bad).unwrap_err();
            assert_eq!(e.code, crate::error::Code::InvalidArgument, "{bad}");
            assert!(e.message.contains("`.git` の別名"), "{bad}: {e}");
            assert!(validate_doc_path(bad).is_ok(), "{bad}");
        }
        // HFS+ が無視する文字を除くと `.git` になる名前（core.protectHFS。macOS で既定オン）
        for c in [
            '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}',
            '\u{202d}', '\u{202e}', '\u{206a}', '\u{206b}', '\u{206c}', '\u{206d}', '\u{206e}',
            '\u{206f}', '\u{feff}',
        ] {
            for bad in [
                format!("{c}.git/x.md"),
                format!("{c}.GiT/x.md"),
                format!("a/{c}.git/x.md"),
                format!("{c}.git{c}/x.md"),
                format!("{c}{c}.g{c}i{c}t/x.md"),
            ] {
                let e = validate_writable_doc_path(&bad).unwrap_err();
                assert_eq!(e.code, crate::error::Code::InvalidArgument, "{bad:?}");
                assert!(e.message.contains("`.git` の別名"), "{bad:?}: {e}");
                assert!(validate_doc_path(&bad).is_ok(), "{bad:?}");
            }
        }
        // 見えない文字を挟んだ `git~1` も断る
        for bad in [
            "\u{200c}git~1/x.md",
            "git\u{200c}~1/x.md",
            "GIT~1\u{feff}/x.md",
            "\u{200d}git~1./x.md",
            "a/git~1\u{206a} /x.md",
        ] {
            let e = validate_writable_doc_path(bad).unwrap_err();
            assert_eq!(e.code, crate::error::Code::InvalidArgument, "{bad:?}");
            assert!(e.message.contains("`.git` の別名"), "{bad:?}: {e}");
            assert!(validate_doc_path(bad).is_ok(), "{bad:?}");
        }
        // git が受け付ける近い名前は書ける
        for ok in [
            "git~1.md",
            "git~2/x.md",
            "git~10/x.md",
            "agit~1/x.md",
            "git~1x/a.md",
            "git~1.x/a.md",
            "gitmod~1/x.md",
            "gi7eba~1/x.md",
            "\u{200b}.git/x.md",
            "\u{2029}.git/x.md",
            "\u{202f}.git/x.md",
            "\u{2069}.git/x.md",
            "\u{fffe}.git/x.md",
            "\u{ad}.git/x.md",
            "\u{200c}.gitx/x.md",
            "\u{200c}.gitmodules/x.md",
            "\u{200c}.foo/x.md",
        ] {
            assert!(validate_writable_doc_path(ok).is_ok(), "{ok:?}");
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

    /// Windows でもリンク先 `a:b.md` をドライブ名付きと読まず、ほかの OS と同じに解決する（#75）
    #[test]
    fn resolves_drive_like_links_on_every_os() {
        assert_eq!(
            resolve_link("ops/a.md", "a:b.md").as_deref(),
            Some("ops/a:b.md")
        );
        assert_eq!(resolve_link("a.md", "C:x.md").as_deref(), Some("C:x.md"));
        assert_eq!(resolve_link("a.md", "/a:b.md").as_deref(), Some("a:b.md"));
        assert_eq!(resolve_link("a.md", "C:/x.md").as_deref(), Some("C:/x.md"));
        assert_eq!(
            resolve_link("ops/a.md", "../C:/x.md").as_deref(),
            Some("C:/x.md")
        );
        // `\` は区切りにしない（git のパスと同じ。Windows でも `..\x.md` を `../x.md` と読まない）
        assert_eq!(
            resolve_link("ops/a.md", "..\\x.md").as_deref(),
            Some("ops/..\\x.md")
        );
        // 空の区切りと `.` は飛ばす。`//` で始まるものは今までどおり None
        assert_eq!(
            resolve_link("ops/a.md", "./b//c.md/").as_deref(),
            Some("ops/b/c.md")
        );
        assert_eq!(resolve_link("ops/a.md", "//x.md"), None);
    }

    #[test]
    fn doc_stem_matches_file_stem_rules() {
        for (path, stem) in [
            ("a.md", "a"),
            ("ops/a.md", "a"),
            ("ops/a.v2.md", "a.v2"),
            ("a:b.md", "a:b"),
            ("C:x.md", "C:x"),
            ("ops/a:b.md", "a:b"),
            ("決済/エラー.md", "エラー"),
            (".md", ".md"),
            ("a", "a"),
        ] {
            assert_eq!(doc_stem(path), stem, "{path}");
        }
    }

    #[test]
    fn folder_filter() {
        assert!(in_folder("ops/a.md", "ops"));
        assert!(in_folder("ops/a.md", "/ops/"));
        assert!(!in_folder("opsx/a.md", "ops"));
        assert!(in_folder("a.md", ""));
    }
}
