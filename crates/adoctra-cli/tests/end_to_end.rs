//! Cross-crate integration test.

use adoctra::Backend;

/// A path as the CLI names it, like Ruby's `File.expand_path`: canonical,
/// without Windows' verbatim prefix (`\\?\C:\x` is `C:/x`) and with forward
/// slashes. `std`'s `canonicalize` alone is that only off Windows.
fn ruby_path(path: &std::path::Path) -> String {
    adoctra::posixify_path(adoctra_host::canonicalize(path).unwrap().to_str().unwrap())
}

#[test]
fn binary_marker_reports_keep_conversion_cursors_and_explicit_editor_byte_ranges() {
    use std::process::Command;
    let root =
        std::env::temp_dir().join(format!("adoctra-cli-binary-markers-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let source = root.join("main.adoc");
    std::fs::write(&source, "include::part.adoc[encoding=BINARY,tag=body]").unwrap();
    std::fs::write(
        root.join("part.adoc"),
        b"\xff// end::body[]\n\xfe// tag::body[]\n*good*\n",
    )
    .unwrap();
    for backend in ["html", "json"] {
        for editor in [false, true] {
            let mut command = Command::new(env!("CARGO_BIN_EXE_adoctra"));
            command
                .arg(&source)
                .args(["--embedded", "--stdout", "--to", backend]);
            if editor {
                command.args(["--diagnostics", "editor"]);
            }
            let output = command.output().unwrap();
            assert!(output.status.success());
            let text = String::from_utf8(output.stdout).unwrap();
            let diagnostics = String::from_utf8(output.stderr).unwrap();
            assert!(
                text.contains("good") && !text.contains('\u{fffd}'),
                "{text}"
            );
            assert_eq!(diagnostics.lines().count(), 2, "{diagnostics}");
            if editor {
                for line in [1, 2] {
                    assert!(
                        diagnostics.contains(&format!(
                            "part.adoc:{line}:5: warning at omitted bytes 4..15:"
                        )),
                        "{diagnostics}"
                    );
                }
            } else {
                assert!(
                    diagnostics
                        .lines()
                        .all(|line| line.contains("main.adoc:1: warning:")),
                    "{diagnostics}"
                );
                assert!(diagnostics.contains("unexpected end tag 'body' at line 1"));
                assert!(diagnostics.contains("unclosed tag 'body' starting at line 2"));
            }
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_skips_invalid_utf8_and_binary_lines_without_printing_replacement_text() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-sparse-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let source = root.join("main.adoc");
    for (selector, bytes) in [
        ("lines=1;3", &b"*first*\r\n\xff\r\n*last*\r\n"[..]),
        (
            "tag=body",
            &b"\xff\n// tag::body[]\n*first*\n*last*\n// end::body[]\n\xff"[..],
        ),
    ] {
        std::fs::write(root.join("part.adoc"), bytes).unwrap();
        for encoding in ["UTF-8", "BINARY"] {
            std::fs::write(
                &source,
                format!("include::part.adoc[encoding={encoding},{selector}]"),
            )
            .unwrap();
            for backend in ["html", "json"] {
                let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
                    .arg(&source)
                    .args(["--embedded", "--stdout", "--to", backend])
                    .output()
                    .unwrap();
                assert!(output.status.success());
                assert!(output.stderr.is_empty(), "{:?}", output.stderr);
                let text = String::from_utf8(output.stdout).unwrap();
                assert!(text.contains("first") && text.contains("last"), "{text}");
                assert!(!text.contains('\u{fffd}'), "{text}");
            }
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_bom_tags_and_encoded_lf_follow_raw_reader_lines() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-bom-tags-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let source = root.join("main.adoc");
    for (text, selector, expected) in [
        (
            "// tag::body[]\n*shown*\n// end::body[]\n*outside*\n",
            "tag=!body",
            "<strong>shown</strong> <strong>outside</strong>",
        ),
        ("first上second", "lines=1;2", "first上 second"),
        (
            "----\nfirst上second\n----\n",
            "lines=1;2;3;4",
            "first上\nsecond",
        ),
    ] {
        let mut bytes = vec![0xfe, 0xff];
        for unit in text.encode_utf16() {
            bytes.extend(unit.to_be_bytes());
        }
        std::fs::write(root.join("part.adoc"), bytes).unwrap();
        std::fs::write(&source, format!("include::part.adoc[{selector}]")).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .arg(&source)
            .args(["--embedded", "--stdout"])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(out.stderr.is_empty(), "{:?}", out.stderr);
        let html = String::from_utf8(out.stdout).unwrap();
        assert!(html.contains(expected), "{html:?}");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_skipping_implicit_utf16_bom_preserves_nuls_in_html_and_json() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-bom-order-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let source = root.join("main.adoc");
    let included = root.join("part.adoc");
    for little in [true, false] {
        let mut bytes = if little {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        for unit in "*one*\n*two*\n*three*\n".encode_utf16() {
            bytes.extend(if little {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            });
        }
        std::fs::write(&included, bytes).unwrap();
        for encoding in ["UTF-8", "BINARY"] {
            std::fs::write(
                &source,
                format!("include::part.adoc[encoding={encoding},lines=2]"),
            )
            .unwrap();
            for backend in ["html", "json"] {
                let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
                    .arg(&source)
                    .args(["--embedded", "--stdout", "--to", backend])
                    .output()
                    .unwrap();
                assert!(output.status.success());
                assert!(output.stderr.is_empty());
                let text = String::from_utf8(output.stdout).unwrap();
                if backend == "html" {
                    assert!(text.contains("\0<strong>\0t\0w\0o\0</strong>"), "{text:?}");
                } else {
                    assert!(text.contains(r"\u0000"), "{text}");
                }
                assert!(!text.contains('\u{fffd}'));
            }
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_finite_include_selection_ignores_only_the_unconsumed_invalid_tail() {
    use std::process::Command;
    let root =
        std::env::temp_dir().join(format!("adoctra-cli-include-prefix-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let source = root.join("main.adoc");
    std::fs::write(root.join("part.adoc"), b"*\x95\x5c*\r\n\x81\nlast\n").unwrap();
    for selection in [
        "lines=1",
        "lines=1..1,tag=missing",
        "lines=2",
        "lines=3",
        "lines=1..",
        "tag=body",
    ] {
        std::fs::write(
            &source,
            format!("include::part.adoc[encoding=Shift_JIS,{selection},opts=optional]"),
        )
        .unwrap();
        for backend in ["html", "json"] {
            let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
                .arg(&source)
                .args(["--embedded", "--stdout", "--to", backend])
                .output()
                .unwrap();
            assert!(output.status.success());
            let text = String::from_utf8(output.stdout).unwrap();
            let error = String::from_utf8(output.stderr).unwrap();
            if selection.starts_with("lines=1") && selection != "lines=1.." {
                assert!(error.is_empty(), "{error}");
                assert!(text.contains("表"), "{text}");
            } else {
                assert!(
                    error.contains("include file not readable:"),
                    "{selection}: {error}"
                );
                assert!(text.contains("Unresolved directive"), "{text}");
            }
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_decodes_include_files_and_reports_read_errors_at_the_directive() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-encodings-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let source = root.join("main.adoc");
    let included = root.join("part.adoc");
    for (encoding, bytes, expected) in [
        ("CP1251", &b"*\xcf\xf0\xe8\xe2\xe5\xf2*\r\n"[..], "Привет"),
        (
            "Shift_JIS",
            &b"*\x93\xfa\x96\x7b\x8c\xea*\r\n"[..],
            "日本語",
        ),
        ("Windows-31J", &b"*\x81\x60\xfa\x40*\r\n"[..], "～ⅰ"),
        ("EUC-JP", &b"*\x8f\xa2\xaf\xa1\xc1*\r\n"[..], "˘〜"),
        ("eucJP-ms", &b"*\x8f\xf3\xf3\xa1\xc1*\r\n"[..], "ⅰ～"),
        ("CP51932", &b"*\xc6\xfc\xcb\xdc\xb8\xec*\r\n"[..], "日本語"),
        ("Big5", &b"*\xa4\xa4\xa4\xe5\xa4\x5c*\r\n"[..], "中文么"),
        ("Big5-HKSCS:2008", &b"*\x8e\x40\xa1\x45*\r\n"[..], "𣻗•"),
        ("Big5-UAO", &b"*\x81\x40\x88\x62*\r\n"[..], "丗论"),
        ("CP950", &b"*\xfe\x40\xc6\xa1*\r\n"[..], "\u{e274}\u{f6b1}"),
        ("CP951", &b"*\xfe\x40\xc6\xa1*\r\n"[..], "鑂①"),
        ("eucKR", &b"*\xb0\xa1\xa2\xe6*\r\n"[..], "가€"),
        ("CP949", &b"*\x81\x41\xc6\x52*\r\n"[..], "갂힣"),
        ("CP50220", &b"*\x1b$B!A-!\x1b(B\x0e1\x0f*\r\n"[..], "～①ｱ"),
        (
            "UTF8-KDDI",
            "*\u{e4cc}\u{e522}\u{e4a6}*\r\n".as_bytes(),
            "🇯🇵1\u{20e3}🅿",
        ),
        (
            "utf8-kddi",
            "*\u{efa5}\u{effb}\u{ef7e}*\r\n".as_bytes(),
            "🇯🇵1\u{20e3}🅿",
        ),
        ("UTF8-KDDI", "*😀*\r\n".as_bytes(), "😀"),
        (
            "UTF8-MAC",
            "*e\u{301} A\u{30a}\u{301} \u{1100}\u{1161}\u{11a8}*\r\n".as_bytes(),
            "é Ǻ 각",
        ),
        (
            "utf-8-hfs",
            "*\u{3b9}\u{308}\u{301}*\r\n".as_bytes(),
            "\u{3ca}\u{301}",
        ),
        (
            "CESU-8",
            &b"*\xed\xa0\xbd\xed\xb8\x80\xed\xa0\x80\xed\xb0\x80*\r\n"[..],
            "😀\u{10000}",
        ),
        (
            "cesu-8",
            "*日本語 1\u{20e3}*\r\n".as_bytes(),
            "日本語 1\u{20e3}",
        ),
        (
            "UTF8-SoftBank",
            "*\u{e04a}\u{e50b}\u{e21c}\u{e14f}*\r\n".as_bytes(),
            "☀🇯🇵1\u{20e3}🅿",
        ),
        ("utf8-softbank", "*😀*\r\n".as_bytes(), "😀"),
        (
            "UTF8-DoCoMo",
            "*\u{e63e}\u{e6e2}\u{e66c}*\r\n".as_bytes(),
            "☀1\u{20e3}🅿",
        ),
        ("utf8-docomo", "*😀🇯🇵*\r\n".as_bytes(), "😀🇯🇵"),
        (
            "SJIS-SoftBank",
            &b"*\xf6\xe4\xf2\xe5\xf1\xd4*\r\n"[..],
            "🇯🇵1\u{20e3}🅿",
        ),
        (
            "sjis-softbank",
            &b"*\xfb\xab\xf7\xbc\xf7\x90*\r\n"[..],
            "🇯🇵1\u{20e3}🅿",
        ),
        (
            "SJIS-DoCoMo",
            &b"*\xf9\x87\xf9\x85\xf8\xcd*\r\n"[..],
            "1\u{20e3}#\u{20e3}🅿",
        ),
        (
            "SJIS-KDDI",
            &b"*\xf6\xa5\xf6\xfb\xf6\x7e*\r\n"[..],
            "🇯🇵1\u{20e3}🅿",
        ),
        (
            "EUC-JIS-2004",
            &b"*\x8f\xa1\xa1\x8f\xfe\xf6\x8e\xb1*\r\n"[..],
            "𠂉𪚲ｱ",
        ),
        ("EUC-JISX0213", &b"*\xa2\xaf\xa2\xb2*\r\n"[..], "＇～"),
        (
            "ISO-2022-JP-KDDI",
            &b"*\x1b$Bv'v}u_\x1b(B*\r\n"[..],
            "🇯🇵1\u{20e3}🅿",
        ),
        (
            "stateless-ISO-2022-JP-KDDI",
            &b"*\x92\xf6\xa7\x92\xf6\xfd\x92\xf5\xdf*\r\n"[..],
            "🇯🇵1\u{20e3}🅿",
        ),
        (
            "stateless-ISO-2022-JP",
            &b"*\x92\xc6\xfc\x90\xcb\xdc\x92\xb8\xec*\r\n"[..],
            "日本語",
        ),
        ("cp50221", &b"*\x1b$B!A-!\x1b(B\xb1*\r\n"[..], "～①ｱ"),
        ("ISO2022-JP", &b"*\x1b$BF|K\\8l\x1b(B*\r\n"[..], "日本語"),
        ("GB2312", &b"*\xd6\xd0\xb9\xfa*\r\n"[..], "中国"),
        ("GB12345", &b"*\xd6\xd0\xb9\xfa*\r\n"[..], "中國"),
        ("CP936", &b"*\x80\x81\x40*\r\n"[..], "€丂"),
        (
            "GB18030",
            &b"*\x95\x30\x85\x32\xa8\xbc\x81\x35\xf4\x37*\r\n"[..],
            "🙂\u{e7c7}ḿ",
        ),
    ] {
        std::fs::write(
            &source,
            format!("include::part.adoc[encoding={encoding}]\n"),
        )
        .unwrap();
        std::fs::write(&included, bytes).unwrap();
        for backend in ["html", "json"] {
            let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
                .arg(&source)
                .args(["--embedded", "--stdout", "--to", backend])
                .output()
                .unwrap();
            assert!(output.status.success());
            assert!(output.stderr.is_empty(), "{:?}", output.stderr);
            assert!(String::from_utf8(output.stdout).unwrap().contains(expected));
        }
    }
    for (encoding, bytes) in [
        ("UTF-16LE", &b"\x00\xd8"[..]),
        ("Shift_JIS", &b"\x81"[..]),
        ("Windows-31J", &b"\xfc\xfc"[..]),
        ("EUC-JP", &b"\x8f\xa2"[..]),
        ("eucJP-ms", &b"\x8e\xe0"[..]),
        ("CP51932", &b"\x8f\xa2\xaf"[..]),
        ("Big5", &b"\x81\x40"[..]),
        ("Big5-HKSCS", &b"\x88\x62"[..]),
        ("Big5-UAO", &b"\xa4\x7f"[..]),
        ("CP950", &b"\xa4"[..]),
        ("CP951", &b"\xff"[..]),
        ("EUC-KR", &b"\x81\x41"[..]),
        ("CP949", &b"\x81"[..]),
        ("CP50220", &b"\x1b(I1\n"[..]),
        ("UTF8-KDDI", "\u{e472}".as_bytes()),
        ("UTF8-KDDI", &b"\xed\xa0\x80"[..]),
        ("UTF8-KDDI", &b"\xff\xfeA\0"[..]),
        ("UTF8-MAC", &b"\xed\xa0\x80"[..]),
        ("UTF-8-HFS", &b"\xff"[..]),
        ("UTF8-MAC", &b"\xff\xfeA\0"[..]),
        ("CESU-8", &b"\xed\xa0\x80"[..]),
        ("CESU-8", &b"\xed\xb0\x80"[..]),
        ("CESU-8", "😀".as_bytes()),
        ("CESU-8", &b"\xc0\x80"[..]),
        ("CESU-8", &b"\xff\xfeA\0"[..]),
        ("UTF8-SoftBank", "\u{e059}".as_bytes()),
        ("UTF8-SoftBank", &b"\xed\xa0\x80"[..]),
        ("UTF8-SoftBank", &b"\xff\xfeA\0"[..]),
        ("UTF8-DoCoMo", "\u{e6f1}".as_bytes()),
        ("UTF8-DoCoMo", &b"\xed\xa0\x80"[..]),
        ("UTF8-DoCoMo", &b"\xff\xfeA\0"[..]),
        ("SJIS-SoftBank", &b"\xf9\x9a"[..]),
        ("SJIS-SoftBank", &b"\xf6\x7f"[..]),
        ("SJIS-DoCoMo", &b"\xf9\x96"[..]),
        ("SJIS-DoCoMo", &b"\xf9\x7f"[..]),
        ("SJIS-KDDI", &b"\xf6\x4a"[..]),
        ("SJIS-KDDI", &b"\xf6\x7f"[..]),
        ("EUC-JIS-2004", &b"\xa4\xf7"[..]),
        ("EUC-JISX0213", &b"\x8f\xa1"[..]),
        ("ISO-2022-JP-KDDI", &b"\x1b$@$\""[..]),
        ("ISO-2022-JP-KDDI", &b"\x1b$Bu+\x1b(B"[..]),
        ("stateless-ISO-2022-JP-KDDI", &b"\x90\xa4\xa2"[..]),
        ("stateless-ISO-2022-JP-KDDI", &b"\x92\xf5\xab"[..]),
        ("stateless-ISO-2022-JP", &b"\x92\xa4"[..]),
        ("stateless-ISO-2022-JP", &b"\x1b$B$\"\x1b(B"[..]),
        ("CP50221", &b"\x1b$B$\x0e"[..]),
        ("ISO-2022-JP", &b"\x1b$B$\"\n"[..]),
        ("ISO2022-JP", &b"\x1b$"[..]),
        ("GB2312", &b"\x80"[..]),
        ("GB12345", &b"\xa8\xbc"[..]),
        ("GBK", &b"\xa8\xbc"[..]),
        ("GB18030", &b"\x84\x31\xa5\x30"[..]),
    ] {
        std::fs::write(
            &source,
            format!("include::part.adoc[encoding={encoding},opts=optional]\n\nafter\n"),
        )
        .unwrap();
        std::fs::write(&included, bytes).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .arg(&source)
            .args(["--embedded", "--stdout"])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            format!(
                "adoctra: {}:1: error: include file not readable: {}\n",
                ruby_path(&source),
                ruby_path(&included)
            )
        );
        let html = String::from_utf8(output.stdout).unwrap();
        assert!(html.contains("Unresolved directive in main.adoc"), "{html}");
        assert!(html.contains("after"));
    }
    std::fs::remove_dir_all(root).unwrap();
}

fn diagnostic_output(source: &str, mode: Option<&str>) -> String {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut command = Command::new(env!("CARGO_BIN_EXE_adoctra"));
    command.args(["-", "--stdout", "--embedded"]);
    if let Some(mode) = mode {
        command.args(["--diagnostics", mode]);
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn cli_default_diagnostics_match_conversion_messages_and_warn_threshold() {
    for (source, expected) in [
        (
            "----\ntext\n",
            "adoctra: -:1: warning: unterminated listing block\n",
        ),
        (
            "\nendif::x[]\n",
            "adoctra: -:2: error: unmatched preprocessor directive: endif::x[]\n",
        ),
        (
            ":attribute-missing: warn\n\nЖ {missing}",
            "adoctra: warning: skipping reference to missing attribute: missing\n",
        ),
        ("See <<missing>>.", ""),
        ("ifdef::x[]\ntext\n", ""),
    ] {
        assert_eq!(diagnostic_output(source, None), expected, "{source}");
        assert_eq!(
            diagnostic_output(source, Some("compat")),
            expected,
            "{source}"
        );
        assert!(
            !diagnostic_output(source, Some("editor")).is_empty(),
            "{source}"
        );
    }
}

#[test]
fn cli_editor_keeps_physical_unicode_coordinates_and_original_severity() {
    let source = ":attribute-missing: warn\r\n\r\nЖ🙂 {missing}\r\n";
    let start = source.find("{missing}").unwrap();
    assert_eq!(diagnostic_output(source, Some("editor")), format!(
        "adoctra: -:3:4: warning at {start}..{}: skipping reference to missing attribute: missing\n", start + 9));
    assert_eq!(
        diagnostic_output("----\ntext\n", Some("editor")),
        "adoctra: -:1:1: error at 0..4: unterminated listing block (missing closing `----`)\n"
    );
}

#[test]
fn cli_document_paths_resolve_nested_includes_and_render_in_html_and_json() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-paths-{}", std::process::id()));
    std::fs::create_dir_all(root.join("nested")).unwrap();
    std::fs::write(
        root.join("guide.adoc"),
        "= {docname}\n\ninclude::{docdir}/nested/part.adoc[]",
    )
    .unwrap();
    std::fs::write(
        root.join("nested/part.adoc"),
        "include::{docdir}/{docname}.txt[]",
    )
    .unwrap();
    std::fs::write(
        root.join("guide.txt"),
        "{docname} {docfilesuffix} {docfile}",
    )
    .unwrap();
    let display_path = ruby_path(&root.join("guide.adoc"));
    for format in ["html", "json"] {
        let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .arg(root.join("guide.adoc"))
            .args(["--to", format, "--stdout"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        assert!(output.stderr.is_empty(), "{:?}", output.stderr);
        let rendered = String::from_utf8(output.stdout).unwrap();
        if format == "html" {
            assert!(rendered.contains("<h1>guide</h1>"), "{rendered}");
            assert!(
                rendered.contains(&format!("<p>guide .adoc {display_path}</p>")),
                "{rendered}"
            );
        } else {
            for value in ["guide", ".adoc", display_path.as_str()] {
                assert!(
                    rendered.contains(&format!(r#""value":"{value}""#)),
                    "{rendered}"
                );
            }
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn parse_then_render_html() {
    let doc = adoctra::parse("= Title\n\nHello *world*").document;
    let html = String::from_utf8(adoctra::html::HtmlBackend::new().convert(&doc).unwrap()).unwrap();
    assert!(html.contains("<h1>Title</h1>"));
    assert!(html.contains("<strong>world</strong>"));
}

#[test]
fn diagnostics_are_reported_not_fatal() {
    let result = adoctra::parse("----\nunterminated");
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.document.blocks.len(), 1);
}

#[test]
fn cross_reference_resolves_to_section() {
    // A section gets an auto id; `<<id>>` resolves to its title, end to end.
    let result = adoctra::parse("== Hello\n\nSee <<_hello>>.");
    assert!(result.diagnostics.is_empty());
    let html = String::from_utf8(
        adoctra::html::HtmlBackend::new()
            .convert(&result.document)
            .unwrap(),
    )
    .unwrap();
    assert!(html.contains("<h2 id=\"_hello\">Hello</h2>"), "got: {html}");
    assert!(
        html.contains("<a href=\"#_hello\">Hello</a>"),
        "got: {html}"
    );
}

#[test]
fn unresolved_cross_reference_is_a_diagnostic() {
    let result = adoctra::parse("See <<missing>>.");
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].severity, adoctra::Severity::Warning);
}

#[test]
fn tokens_drive_highlighting() {
    let toks = adoctra::tokens("= Title\n\ntext *bold*");
    assert!(toks.iter().any(|t| t.kind == adoctra::TokenKind::Heading));
    assert!(toks.iter().any(|t| t.kind == adoctra::TokenKind::Strong));
}

#[test]
fn reference_in_block_title_renders_in_html_and_json() {
    let source = ".See <<_target>>\n----\ncode\n----\n\n== Target";
    let result = adoctra::parse(source);
    assert!(result.diagnostics.is_empty());
    let html = String::from_utf8(
        adoctra::html::HtmlBackend::new()
            .convert(&result.document)
            .unwrap(),
    )
    .unwrap();
    assert!(
        html.contains("<div class=\"title\">See <a href=\"#_target\">Target</a></div>"),
        "{html}"
    );
    let json = String::from_utf8(
        adoctra::json::JsonBackend::new()
            .convert(&result.document)
            .unwrap(),
    )
    .unwrap();
    assert!(json.contains(r##""title":[{"name":"text","value":"See "},{"name":"xref","target":"#_target","refid":"_target","inlines":[{"name":"text","value":"Target"}]}]"##), "{json}");
}

#[test]
fn header_and_body_attribute_values_reach_html_and_json() {
    let result = adoctra::parse("= Doc\n:who: first\n\n{who}\n\n:who: second\n\n{who}");
    let html = String::from_utf8(
        adoctra::html::HtmlBackend::new()
            .convert(&result.document)
            .unwrap(),
    )
    .unwrap();
    assert!(
        html.contains("<p>first</p>") && html.contains("<p>second</p>"),
        "{html}"
    );
    assert!(!html.contains(":who:"));
    let json = String::from_utf8(
        adoctra::json::JsonBackend::new()
            .convert(&result.document)
            .unwrap(),
    )
    .unwrap();
    assert!(
        json.contains(r#""value":"first""#) && json.contains(r#""value":"second""#),
        "{json}"
    );
}

#[test]
fn cli_diagnostic_has_source_line_and_unicode_column() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new(env!("CARGO_BIN_EXE_adoctra"))
        .args(["--diagnostics", "editor"])
        .args(["-", "--stdout"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all("Привет <<missing>>".as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("-:1:8: warning"), "{stderr}");
}

#[test]
fn header_declarations_and_resolved_values_reach_backends() {
    let result = adoctra::parse(
        "= Doc\nJane Doe <jane@example.org>\nv2, today: Draft\n\nBy {author}, version {revnumber}.",
    );
    let html = String::from_utf8(
        adoctra::html::HtmlBackend::embedded()
            .convert(&result.document)
            .unwrap(),
    )
    .unwrap();
    assert!(html.contains("<p>By Jane Doe, version 2.</p>"), "{html}");
    assert!(!html.contains("jane@example.org"));
    // A standalone document shows the declarations in its header.
    let html = String::from_utf8(
        adoctra::html::HtmlBackend::new()
            .convert(&result.document)
            .unwrap(),
    )
    .unwrap();
    assert!(
        html.contains(
            "<span id=\"email\" class=\"email\"><a href=\"mailto:jane@example.org\">jane@example.org</a></span><br>\n\
             <span id=\"revnumber\">version 2,</span>\n<span id=\"revdate\">today</span>\n\
             <br><span id=\"revremark\">Draft</span>"
        ),
        "{html}"
    );
    let json = String::from_utf8(
        adoctra::json::JsonBackend::new()
            .convert(&result.document)
            .unwrap(),
    )
    .unwrap();
    assert!(json.contains(r#""header":{"authors":[{"name":"Jane Doe","firstname":"Jane","middlename":null,"lastname":"Doe","initials":"JD","email":"jane@example.org"}],"revision":{"number":"2","date":"today","remark":"Draft"},"title":"Doc"}"#), "{json}");
    assert!(json.contains(r#""value":"Jane Doe""#), "{json}");
}

#[test]
fn comments_are_omitted_in_html_and_json_but_verbatim_is_preserved() {
    let source = "= Doc\n// hidden author note\nJane Doe\n\none\n// secret\n*two*\n\n////\n<<missing>>\n////\n\n----\n// visible\n----";
    let result = adoctra::parse(source);
    assert!(result.diagnostics.is_empty());
    let html = String::from_utf8(
        adoctra::html::HtmlBackend::new()
            .convert(&result.document)
            .unwrap(),
    )
    .unwrap();
    assert!(html.contains("<p>one <strong>two</strong></p>"), "{html}");
    assert!(html.contains("// visible"));
    let json = String::from_utf8(
        adoctra::json::JsonBackend::new()
            .convert(&result.document)
            .unwrap(),
    )
    .unwrap();
    assert!(json.contains(r#""text":"// visible""#), "{json}");
    for output in [html, json] {
        assert!(
            !output.contains("secret")
                && !output.contains("hidden author")
                && !output.contains("missing"),
            "{output}"
        );
    }
}

#[test]
fn cli_file_resource_reports_canonical_source_name_and_renders_content() {
    use std::process::Command;
    let path =
        std::env::temp_dir().join(format!("adoctra-cli-resource-{}.adoc", std::process::id()));
    std::fs::write(&path, "Привет <<missing>>").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
        .args(["--diagnostics", "editor"])
        .arg(&path)
        .arg("--stdout")
        .output()
        .unwrap();
    let canonical = ruby_path(&path);
    std::fs::remove_file(&path).unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(&format!("{canonical}:1:8: warning")),
        "{stderr}"
    );
    assert!(String::from_utf8(output.stdout).unwrap().contains("Привет"));
}

#[test]
fn cli_expands_nested_includes_and_reports_child_locations_and_denied_paths() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-includes-{}", std::process::id()));
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(
        root.join("main.adoc"),
        "include::sub/child.adoc[]\n\ninclude::../outside.adoc[]\n\nafter",
    )
    .unwrap();
    std::fs::write(root.join("sub/child.adoc"), "Я *текст* <<missing>>").unwrap();
    // An existing resource outside the root must still be denied.
    let outside = root.with_file_name(format!("adoctra-outside-{}.adoc", std::process::id()));
    std::fs::write(&outside, "must not leak").unwrap();
    let target = format!("../{}", outside.file_name().unwrap().to_str().unwrap());
    std::fs::write(
        root.join("main.adoc"),
        format!("include::sub/child.adoc[]\n\ninclude::{target}[]\n\nafter"),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
        .args(["--diagnostics", "editor"])
        .arg(root.join("main.adoc"))
        .arg("--stdout")
        .output()
        .unwrap();
    let child = ruby_path(&root.join("sub/child.adoc"));
    std::fs::remove_dir_all(&root).unwrap();
    std::fs::remove_file(outside).unwrap();
    assert!(output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains(&format!("{child}:1:11: warning")),
        "{stderr}"
    );
    // Like Ruby, the jail recovers the path inside the root, where the file
    // does not exist. The directive's byte range depends on the PID's length.
    let directive = format!("27..{}", 27 + format!("include::{target}[]").len());
    assert!(
        stderr.contains(&format!(
            "warning at {directive}: include file has illegal reference to ancestor of jail; recovering automatically"
        )) && stderr.contains(&format!("error at {directive}: include failed (NotFound)")),
        "{stderr}"
    );
    let html = String::from_utf8(output.stdout).unwrap();
    assert!(
        html.contains("<strong>текст</strong>") && html.contains("<p>after</p>"),
        "{html}"
    );
    assert!(!html.contains("must not leak"));
}

#[test]
fn included_document_has_the_same_html_and_json_as_a_single_logical_stream() {
    use adoctra::{parse_resource, MemoryResources, ParseOptions, SourceMap};
    let mut resources = MemoryResources::new();
    resources
        .insert("main.adoc", "= Doc\n\ninclude::part.adoc[]\n\n== Target")
        .unwrap();
    resources
        .insert(
            "part.adoc",
            ".See <<_target>>\n====\n* first\n* second\n====",
        )
        .unwrap();
    let mut sources = SourceMap::new();
    let source_id = sources.load("main.adoc", None, &resources).unwrap();
    let result = parse_resource(
        &mut sources,
        &ParseOptions {
            source_id,
            ..Default::default()
        },
        &resources,
    )
    .unwrap();
    let expected =
        adoctra::parse("= Doc\n\n.See <<_target>>\n====\n* first\n* second\n====\n\n== Target");
    assert!(result.diagnostics.is_empty());
    for backend in [
        Box::new(adoctra::html::HtmlBackend::new()) as Box<dyn adoctra::Backend>,
        Box::new(adoctra::json::JsonBackend::new()),
    ] {
        assert_eq!(
            backend.convert(&result.document).unwrap(),
            backend.convert(&expected.document).unwrap()
        );
    }
}

#[test]
fn cli_writes_a_standalone_document_or_embedded_content() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let run = |args: &[&str]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"= Doc\nAnn Lee\n\nText.\n")
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let standalone = run(&["-", "--stdout"]);
    assert!(standalone.starts_with("<!DOCTYPE html>\n<html lang=\"en\">"));
    assert!(standalone.contains("<span id=\"author\" class=\"author\">Ann Lee</span>"));
    assert!(standalone.contains("<footer id=\"footer\">"));
    // Embedded content hides the title unless `showtitle` is set.
    for flag in ["-s", "--embedded", "--no-header-footer"] {
        assert_eq!(run(&["-", flag, "--stdout"]), "<p>Text.</p>\n");
    }
    assert_eq!(
        run(&["-", "-s", "-a", "showtitle", "--stdout"]),
        "<h1>Doc</h1>\n<p>Text.</p>\n"
    );
    assert_eq!(
        run(&[
            "-",
            "-s",
            "--attribute",
            "author=X",
            "-a",
            "showtitle=",
            "--stdout"
        ]),
        "<h1>Doc</h1>\n<p>Text.</p>\n"
    );
}

#[test]
fn cli_supplies_dates_docinfo_and_copies_linked_stylesheets() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-document-{}", std::process::id()));
    std::fs::create_dir_all(root.join("css")).unwrap();
    let root = adoctra_host::canonicalize(&root).unwrap();
    std::fs::write(
        root.join("guide.adoc"),
        "= Guide\n:docinfo: shared,private\n\n{docdate} {docyear} {doctime} | {localdatetime}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("docinfo.html"),
        "<meta name=\"t\" content=\"{doctitle}\">\n",
    )
    .unwrap();
    std::fs::write(
        root.join("guide-docinfo-footer.html"),
        "<p>{docname} end</p>",
    )
    .unwrap();
    std::fs::write(root.join("css/my.css"), "body { color: red; }").unwrap();
    let run = |args: &[&str], epoch: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_adoctra"));
        // Safe mode confines the output to the working directory.
        command
            .arg(root.join("guide.adoc"))
            .args(args)
            .current_dir(&root);
        match epoch {
            Some(epoch) => command.env("SOURCE_DATE_EPOCH", epoch),
            None => command.env_remove("SOURCE_DATE_EPOCH"),
        };
        let output = command.output().unwrap();
        (
            output.status.success(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    // SOURCE_DATE_EPOCH fixes both clocks in UTC, and the footer shows it.
    let (ok, html, _) = run(&["--stdout"], Some("86400"));
    assert!(ok);
    assert!(
        html.contains("<p>1970-01-02 1970 00:00:00 UTC | 1970-01-02 00:00:00 UTC</p>"),
        "{html}"
    );
    assert!(
        html.contains("<div id=\"footer-text\">\nLast updated 1970-01-02 00:00:00 UTC\n</div>"),
        "{html}"
    );
    assert!(
        html.contains("<meta name=\"t\" content=\"Guide\">\n</head>"),
        "{html}"
    );
    assert!(html.contains("<p>guide end</p>\n</body>"), "{html}");
    let (ok, _, stderr) = run(&["--stdout"], Some("soon"));
    assert!(!ok);
    assert!(
        stderr.contains("invalid SOURCE_DATE_EPOCH: soon"),
        "{stderr}"
    );
    // Otherwise the document date is the file's modification time.
    let modified = std::fs::metadata(root.join("guide.adoc"))
        .unwrap()
        .modified()
        .unwrap();
    let year = 1970
        + modified
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            / 31_556_952;
    let (ok, html, _) = run(&["--stdout"], None);
    assert!(ok && html.contains(&format!(" {year} ")), "{html}");
    // `-a` overrides; `linkcss` with `copycss` writes the stylesheet next to
    // the output.
    let out = root.join("out/guide.html");
    let (ok, _, _) = run(
        &[
            "-a",
            "linkcss",
            "-a",
            "stylesdir=styles",
            "-o",
            out.to_str().unwrap(),
        ],
        Some("0"),
    );
    assert!(ok);
    let html = std::fs::read_to_string(&out).unwrap();
    assert!(
        html.contains("<link rel=\"stylesheet\" href=\"styles/adoctra.css\">"),
        "{html}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("out/styles/adoctra.css")).unwrap(),
        adoctra::html::STYLESHEET
    );
    // A custom stylesheet is copied from the input's directory, or inlined
    // without `linkcss`.
    let (ok, _, _) = run(
        &[
            "-a",
            "linkcss",
            "-a",
            "stylesheet=css/my.css",
            "-o",
            out.to_str().unwrap(),
        ],
        Some("0"),
    );
    assert!(ok);
    assert_eq!(
        std::fs::read_to_string(root.join("out/css/my.css")).unwrap(),
        "body { color: red; }"
    );
    let (ok, html, _) = run(
        &["-a", "stylesheet=my.css", "-a", "stylesdir=css", "--stdout"],
        Some("0"),
    );
    assert!(
        ok && html.contains("<style>\nbody { color: red; }\n</style>"),
        "{html}"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cli_safe_mode_controls_includes_user_home_and_copied_stylesheets() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-safe-{}", std::process::id()));
    std::fs::create_dir_all(root.join("docs")).unwrap();
    let root = adoctra_host::canonicalize(&root).unwrap();
    std::fs::write(root.join("outside.adoc"), "Outside text").unwrap();
    std::fs::write(
        root.join("docs/main.adoc"),
        "{safe-mode-name} [{user-home}]\n\ninclude::../outside.adoc[]\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .arg(root.join("docs/main.adoc"))
            .args(args)
            .current_dir(&root)
            .env("HOME", "/home/someone")
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8(output.stdout).unwrap(),
        )
    };
    // The default safe mode keeps paths in the input's directory.
    let (ok, html) = run(&["-s", "--stdout"]);
    assert!(ok);
    assert!(html.contains("<p>safe [/home/someone]</p>"), "{html}");
    assert!(html.contains("include::../outside.adoc[]"), "{html}");
    let (_, html) = run(&["-s", "--safe", "--stdout"]);
    assert!(html.contains("<p>safe "), "{html}");
    // Unsafe mode reads anywhere.
    let (_, html) = run(&["-s", "-S", "unsafe", "--stdout"]);
    assert!(html.contains("<p>Outside text</p>"), "{html}");
    // Server mode hides the home; secure mode links includes.
    let (_, html) = run(&["-s", "-S", "server", "--stdout"]);
    assert!(html.contains("<p>server [.]</p>"), "{html}");
    // A unique prefix names a mode, like Ruby's OptionParser.
    let (_, html) = run(&["-s", "-S", "sec", "--stdout"]);
    assert!(
        html.contains("<a href=\"../outside.adoc\" class=\"bare include\">../outside.adoc</a>"),
        "{html}"
    );
    // An unknown (or differently cased) mode is a usage error: the usage
    // goes to stdout and the run fails.
    for mode in ["paranoid", "SECURE"] {
        let (ok, usage) = run(&["-S", mode, "--stdout"]);
        assert!(!ok && usage.starts_with("Usage: adoctra"), "{usage}");
    }
    // Secure mode links the stylesheet but never copies it.
    let out = root.join("out/main.html");
    let (ok, _) = run(&["-S", "secure", "-a", "copycss", "-o", out.to_str().unwrap()]);
    assert!(ok);
    assert!(std::fs::read_to_string(&out)
        .unwrap()
        .contains("<link rel=\"stylesheet\" href=\"./adoctra.css\">"));
    assert!(!root.join("out/adoctra.css").exists());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cli_soft_and_unset_overrides_keep_last_occurrence_across_spellings() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    for (flags, expected) in [
        (vec!["cash=heroes@"], "money"),
        (vec!["cash@=heroes"], "money"),
        (vec!["cash!"], "{cash}"),
        (vec!["!cash"], "{cash}"),
        (vec!["cash!", "cash=heroes@"], "money"),
        (vec!["cash=heroes@", "!cash"], "{cash}"),
        (vec!["cash!@", "cash=heroes"], "heroes"),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_adoctra"));
        command.args(["-", "--embedded", "--stdout"]);
        for flag in &flags {
            command.args(["-a", flag]);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b":cash: money\n\n{cash}")
            .unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success());
        assert!(result.stderr.is_empty());
        assert!(
            String::from_utf8(result.stdout)
                .unwrap()
                .contains(&format!("<p>{expected}</p>")),
            "{flags:?}"
        );
    }
}

#[test]
fn cli_json_attributes_are_opt_in_and_rejected_for_html() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    for (backend, enabled) in [("json", false), ("json", true), ("html", true)] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_adoctra"));
        command.args(["-", "--to", backend, "--stdout"]);
        if enabled {
            command.arg("--json-attributes");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b":v: first\n\n{v}\n\n:v: second\n\n{v}")
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.success(), backend == "json");
        let stdout = String::from_utf8(output.stdout).unwrap();
        if backend == "json" {
            assert!(output.stderr.is_empty());
            assert_eq!(stdout.contains("\"attribute_snapshots\":"), enabled);
            if enabled {
                assert!(stdout.contains("\"v\":\"first\""));
                assert!(stdout.contains("\"v\":\"second\""));
            }
        } else {
            assert!(stdout.is_empty());
            assert!(String::from_utf8(output.stderr)
                .unwrap()
                .contains("--json-attributes requires --to json"));
        }
    }
}

#[test]
fn cli_json_locations_add_each_nodes_start_line() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let run = |args: &[&str]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .args(["-", "--stdout"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"para\n\n.T\n----\nx\n----\n\n* a\n* b\n\n|===\n|c\n|===\n")
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let output = run(&["--to", "json", "--json-locations"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    // Blocks start after their metadata lines; list items and cells too.
    for line in [1, 4, 8, 9, 11, 12] {
        assert!(
            stdout.contains(&format!("\"location\":{{\"file\":\"-\",\"line\":{line}}}")),
            "line {line}: {stdout}"
        );
    }
    assert!(!String::from_utf8(run(&["--to", "json"]).stdout)
        .unwrap()
        .contains("location"));
    let html = run(&["--to", "html", "--json-locations"]);
    assert!(!html.status.success());
    assert!(String::from_utf8(html.stderr)
        .unwrap()
        .contains("--json-locations requires --to json"));
}

#[test]
fn cli_json_references_export_the_catalog() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let run = |args: &[&str]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .args(["-", "--stdout"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"[[a]]\n== A\n\nsee [[inl]]here\n")
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let output = run(&["--to", "json", "--json-references"]);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains(r#""references":[{"id":"a","inline":false},{"id":"inl","inline":true}]"#),
        "{stdout}"
    );
    assert!(!String::from_utf8(run(&["--to", "json"]).stdout)
        .unwrap()
        .contains("\"references\""));
    let html = run(&["--to", "html", "--json-references"]);
    assert!(!html.status.success());
    assert!(String::from_utf8(html.stderr)
        .unwrap()
        .contains("--json-references requires --to json"));
}

#[test]
fn cli_inline_doctype_writes_a_newline_and_embedded_warnings() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    // Like Ruby's CLI: the content and a LF, nothing (and a warning) without
    // an inline candidate, also in embedded mode.
    for (source, embedded, stdout, stderr) in [
        ("a *b*\n\nignored", false, "a <strong>b</strong>\n", ""),
        ("a *b*", true, "a <strong>b</strong>\n", ""),
        (
            "* bullet",
            true,
            "",
            "adoctra: warning: no inline candidate; use the inline doctype to convert a single paragragh, verbatim, or raw block\n",
        ),
        ("// comment", false, "", ""),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_adoctra"));
        command.args(["-", "-a", "doctype=inline", "--stdout"]);
        if embedded {
            command.arg("-s");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(source.as_bytes()).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap(), stdout, "{source}");
        assert_eq!(String::from_utf8(output.stderr).unwrap(), stderr, "{source}");
    }
}

#[test]
fn stdin_reads_relative_to_the_base_directory_like_ruby() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let root = std::env::temp_dir().join(format!("adoctra-cli-base-{}", std::process::id()));
    std::fs::create_dir_all(root.join("sub")).unwrap();
    let root = adoctra_host::canonicalize(&root).unwrap();
    std::fs::write(root.join("sub/part.adoc"), "from the base").unwrap();
    let run = |args: &[&str], cwd: &std::path::Path| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .args(["-", "-s", "--stdout"])
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"include::sub/part.adoc[]\n\n{docdir}\n\ninclude::sub/none.adoc[]")
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let base = root.to_str().unwrap();
    let elsewhere = std::env::temp_dir();
    // `-B` is the root and the docdir (Ruby's base_dir option).
    let (html, stderr) = run(&["-B", base, "-a", "docdir=/ignored"], &elsewhere);
    assert!(html.contains("<p>from the base</p>"), "{html}");
    let shown = ruby_path(&root);
    assert!(html.contains(&format!("<p>{shown}</p>")), "{html}");
    assert_eq!(
        stderr,
        format!("adoctra: -:5: error: include file not found: {shown}/sub/none.adoc\n")
    );
    // Without it, a docdir attribute is the base directory, else the
    // current directory (which becomes docdir).
    let (html, _) = run(&["-a", &format!("docdir={base}")], &elsewhere);
    assert!(html.contains("<p>from the base</p>"), "{html}");
    let (html, _) = run(&[], &root);
    assert!(html.contains("<p>from the base</p>"), "{html}");
    std::fs::remove_dir_all(&root).unwrap();
}

/// Rouge highlights a source listing with custom `subs` in place of
/// `specialcharacters` (Ruby's `highlight`), standalone and embedded: the
/// appended attributes stage then runs over the highlighted HTML.
#[test]
fn cli_highlights_custom_subs_with_rouge() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let source = ":source-highlighter: rouge\n:v: 1.0\n\n[source,java,subs=\"+attributes\"]\n----\nString s = \"{v}\";\n----\n";
    for embedded in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_adoctra"));
        command.args(["-", "--stdout"]);
        if embedded {
            command.arg("-s");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(source.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let html = String::from_utf8(output.stdout).unwrap();
        assert!(
            html.contains("<span class=\"s\">\"1.0\"</span>"),
            "embedded={embedded}: {html}"
        );
    }
}

/// Like Ruby's `copycss` step, the rouge theme of class-mode listings is
/// written into `stylesdir` next to the output, beside adoctra's stylesheet.
#[test]
fn cli_copies_the_rouge_stylesheet_with_linkcss_and_copycss() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-rouge-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let root = adoctra_host::canonicalize(&root).unwrap();
    let source = root.join("doc.adoc");
    std::fs::write(
        &source,
        "= Doc\n:source-highlighter: rouge\n:rouge-style: monokai\n\n[source,java]\n----\nclass A {}\n----\n",
    )
    .unwrap();
    let out = root.join("out/doc.html");
    let run = |extra: &[&str]| {
        let _ = std::fs::remove_dir_all(root.join("out"));
        let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .arg(&source)
            .args([
                "-a",
                "linkcss",
                "-a",
                "stylesdir=css",
                "-o",
                out.to_str().unwrap(),
            ])
            .args(extra)
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(output.status.success());
        std::fs::read_to_string(&out).unwrap()
    };
    let html = run(&[]);
    assert!(
        html.contains("<link rel=\"stylesheet\" href=\"css/rouge-monokai.css\">"),
        "{html}"
    );
    assert!(html.contains("<span class=\"kd\">class</span>"), "{html}");
    let css = std::fs::read_to_string(root.join("out/css/rouge-monokai.css")).unwrap();
    assert!(
        css.starts_with("pre.rouge table td { padding: 5px; }"),
        "{css}"
    );
    // Inline styles need no stylesheet.
    run(&["-a", "rouge-css=style"]);
    assert!(!root.join("out/css/rouge-monokai.css").exists());
    assert!(root.join("out/css/adoctra.css").exists());
    std::fs::remove_dir_all(root).unwrap();
}

/// Ruby's file output (`Asciidoctor.convert` from the CLI): `-D`/`-o`
/// resolved against the working directory (or `-B`) and jailed there from
/// safe mode up, the file named `<docname><outfilesuffix>` next to the input
/// or in `-D`, `outfilesuffix` from an `-o` extension, `outfile`/`outdir`
/// for conversion, the converted string without a final LF, and Ruby's
/// errors for an escaping path or the input as output.
#[test]
fn cli_writes_files_like_ruby_convert() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let root = std::env::temp_dir().join(format!("adoctra-cli-output-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("docs/css")).unwrap();
    let root = adoctra_host::canonicalize(&root).unwrap();
    let root_text = ruby_path(&root);
    std::fs::write(
        root.join("docs/a.adoc"),
        "= A\n\n{outfile}|{outdir}|{outfilesuffix}\n\nifdef::outfile[read]\n",
    )
    .unwrap();
    std::fs::write(root.join("docs/css/my.css"), "p { color: red; }").unwrap();
    let run = |args: &[&str], stdin: Option<&str>| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .args(args)
            .current_dir(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.unwrap_or("").as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let read = |path: &str| std::fs::read_to_string(root.join(path)).unwrap();
    // Next to the input, quietly, without the stream's final LF; the
    // attributes exist for conversion only (not for the preprocessor).
    let (code, out, err) = run(&["docs/a.adoc", "-s"], None);
    assert_eq!((code, out.as_str(), err.as_str()), (Some(0), "", ""));
    assert_eq!(
        read("docs/a.html"),
        format!("<p>{root_text}/docs/a.html|{root_text}/docs|.html</p>")
    );
    // A destination directory, created like `mkdirs`; the document's own
    // outfilesuffix names the file.
    let (code, ..) = run(
        &[
            "docs/a.adoc",
            "-s",
            "-D",
            "out/x",
            "-a",
            "outfilesuffix=.xhtml@",
        ],
        None,
    );
    assert_eq!(code, Some(0));
    assert_eq!(
        read("out/x/a.xhtml"),
        format!("<p>{root_text}/out/x/a.xhtml|{root_text}/out/x|.xhtml</p>")
    );
    // `-o` within `-D` sets outfilesuffix from its extension. Ruby's
    // normalize_system_path jails it in the document's base directory (the
    // input's, or `-B`), not the working directory.
    let (code, _, err) = run(&["docs/a.adoc", "-s", "-D", "out", "-o", "y/b.htm"], None);
    assert_eq!(code, Some(1));
    assert_eq!(
        err,
        format!(
            "adoctra: to_dir y/b.htm is outside of jail: {root_text}/docs (disallowed in safe mode)\n"
        )
    );
    let (code, ..) = run(
        &["docs/a.adoc", "-s", "-B", ".", "-D", "out", "-o", "y/b.htm"],
        None,
    );
    assert_eq!(code, Some(0));
    assert_eq!(
        read("out/y/b.htm"),
        format!("<p>{root_text}/out/y/b.htm|{root_text}/out/y|.htm</p>")
    );
    // Standard input writes a file only with `-o`; `-o -` streams.
    let (code, out, _) = run(&["-", "-s", "-D", "out"], Some("x"));
    assert_eq!((code, out.as_str()), (Some(0), "<p>x</p>\n"));
    let (code, out, _) = run(&["docs/a.adoc", "-s", "-o", "-"], None);
    assert_eq!(code, Some(0));
    assert!(out.ends_with("|.html</p>\n"), "{out}");
    let (code, ..) = run(&["-", "-s", "-o", "in.html"], Some("y"));
    assert_eq!((code, read("in.html").as_str()), (Some(0), "<p>y</p>"));
    // Server mode hides outfile/outdir from the document.
    let (code, ..) = run(&["docs/a.adoc", "-s", "-S", "server", "-o", "s.html"], None);
    assert_eq!(code, Some(0));
    assert_eq!(read("s.html"), "<p>{outfile}|{outdir}|.html</p>");
    // Safe mode jails the output in the working directory (or -B).
    let (code, _, err) = run(&["docs/a.adoc", "-D", "/"], None);
    assert_eq!(code, Some(1));
    assert_eq!(
        err,
        format!("adoctra: to_dir / is outside of jail: {root_text} (disallowed in safe mode)\n")
    );
    let (code, _, err) = run(&["docs/a.adoc", "-o", "../a.html"], None);
    assert_eq!(code, Some(1));
    assert!(
        err.contains(&format!(
            "to_dir ../a.html refers to location outside jail: {root_text} (disallowed in safe mode)"
        )),
        "{err}"
    );
    let (code, _, err) = run(&["docs/a.adoc", "-B", "docs", "-o", "../b.html"], None);
    assert_eq!(code, Some(1), "{err}");
    let (code, ..) = run(&["docs/a.adoc", "-S", "unsafe", "-o", "../b.html"], None);
    assert_eq!(code, Some(0));
    std::fs::remove_file(root.parent().unwrap().join("b.html")).unwrap();
    // The input is never the output.
    let (code, _, err) = run(&["docs/a.adoc", "-a", "outfilesuffix=.adoc"], None);
    assert_eq!(code, Some(1));
    assert_eq!(
        err,
        format!(
            "adoctra: input file and output file cannot be the same: {root_text}/docs/a.adoc\n"
        )
    );
    assert!(read("docs/a.adoc").starts_with("= A"));
    // copycss resolves the stylesheet against the base directory and
    // `stylesdir` against the output directory; a missing one warns with
    // the document's name.
    let (code, _, err) = run(
        &[
            "docs/a.adoc",
            "-a",
            "linkcss",
            "-a",
            "stylesheet=css/my.css",
            "-D",
            "site",
        ],
        None,
    );
    assert_eq!((code, err.as_str()), (Some(0), ""));
    assert_eq!(read("site/css/my.css"), "p { color: red; }");
    let (code, _, err) = run(
        &[
            "docs/a.adoc",
            "-a",
            "linkcss",
            "-a",
            "stylesheet=none.css",
            "-D",
            "site",
        ],
        None,
    );
    assert_eq!(code, Some(0));
    assert_eq!(
        err,
        format!(
            "adoctra: warning: {root_text}/docs/a.adoc: stylesheet does not exist or cannot be read: {root_text}/docs/none.css\n"
        )
    );
    std::fs::remove_dir_all(&root).unwrap();
}

/// Ruby's `Asciidoctor.convert` with `to_file: '/dev/null'` only loads
/// the document: loading messages and `--failure-level` stay, conversion
/// messages (a missing inline SVG) do not, no file is written and no output
/// path is jailed; `-t` reports no conversion time. Regression: adoctra
/// treated `/dev/null` as an output path outside the jail and failed.
#[test]
fn cli_output_to_dev_null_only_loads_like_ruby() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-devnull-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = adoctra_host::canonicalize(&root).unwrap();
    let root_text = ruby_path(&root);
    std::fs::write(
        root.join("a.adoc"),
        "= T\n\n[[a]]\n== A\n\n[[a]]\npara\n\nimage::gone.svg[opts=inline]\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let duplicate =
        format!("adoctra: {root_text}/a.adoc:7: warning: id assigned to block already in use: a\n");
    let (code, out, err) = run(&[
        "a.adoc",
        "-S",
        "secure",
        "-D",
        "/elsewhere",
        "-o",
        "/dev/null",
    ]);
    assert_eq!(
        (code, out.as_str(), err.clone()),
        (Some(0), "", duplicate.clone())
    );
    assert_eq!(
        std::fs::read_dir(&root).unwrap().count(),
        1,
        "nothing is written next to the input"
    );
    let (code, _, err) = run(&["a.adoc", "--failure-level", "WARN", "-o", "/dev/null"]);
    assert_eq!((code, err), (Some(1), duplicate.clone()));
    let (code, _, err) = run(&["a.adoc", "-t", "-o", "/dev/null"]);
    assert_eq!(code, Some(0));
    assert!(
        err.starts_with(&format!("{duplicate}Input file: a.adoc\n")),
        "{err}"
    );
    assert!(
        err.contains("  Time to convert document: 0.00000\n"),
        "{err}"
    );
    // Converting reports the SVG as well, with Ruby's `<stdin>`.
    let (code, _, err) = run(&["a.adoc", "-o", "-"]);
    assert_eq!(code, Some(0));
    assert_eq!(
        err,
        format!(
            "{duplicate}adoctra: warning: <stdin>: SVG does not exist or cannot be read: {root_text}/gone.svg\n"
        )
    );
    std::fs::remove_dir_all(&root).unwrap();
}

/// Ruby's CLI surface (`Asciidoctor::Cli::Options`/`Invoker`): usage and
/// version streams, OptionParser errors, `--failure-level` with `-q`/`-v`,
/// several (globbed) inputs, `-R` with `-D` and `-t`. The CLI matrix
/// (scripts/cli_matrix.py) compares these scenarios with Ruby's command.
#[test]
fn cli_options_and_exit_status_follow_ruby() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-options-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(
        root.join("warn.adoc"),
        "= Doc\n\n=== Skipped\n\nSee <<nope>>.\n",
    )
    .unwrap();
    std::fs::write(root.join("sub/b.adoc"), "b").unwrap();
    std::fs::write(root.join("sub/c.adoc"), "c").unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .args(args)
            .current_dir(&root)
            .output()
            .unwrap();
        (
            output.status.code().unwrap(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    // Usage: stderr and failure without input, stdout and success for -h;
    // a usage error prints its message and the usage on stdout.
    let (code, out, err) = run(&[]);
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(err.starts_with("Usage: adoctra"), "{err}");
    let (code, out, _) = run(&["-s", "-h"]);
    assert_eq!(code, 0);
    assert!(out.starts_with("Usage: adoctra"), "{out}");
    for args in [&["-v"][..], &["-V"]] {
        let (code, out, _) = run(args);
        assert_eq!(code, 0);
        assert!(out.starts_with("adoctra "), "{out}");
    }
    for (args, message) in [
        (&["-d", "B", "warn.adoc"][..], "invalid argument: -d B"),
        (&["-S", "s", "warn.adoc"], "ambiguous argument: -S s"),
        (&["warn.adoc", "-o"], "option missing argument: -o"),
        (&["--bogus", "warn.adoc"], "invalid option: --bogus"),
    ] {
        let (code, out, err) = run(args);
        assert_eq!(code, 1);
        assert_eq!(err, format!("adoctra: {message}\n"));
        assert!(out.starts_with("Usage: adoctra"), "{out}");
    }
    let (code, _, err) = run(&["missing.adoc"]);
    assert_eq!(
        (code, err.as_str()),
        (1, "adoctra: FAILED: input file missing.adoc is missing\n")
    );
    let (code, _, err) = run(&["-b", "foo", "warn.adoc"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("FAILED: missing converter for backend 'foo'. Processing aborted."),
        "{err}"
    );
    // The section warning prints; FATAL (the default) does not fail, WARN
    // does, also with -q (which prints nothing); the reference INFO counts
    // only with -v, which prints it without a location.
    let warning = format!(
        "adoctra: {}/warn.adoc:3: warning: section title out of sequence: expected level 1, got level 2\n",
        ruby_path(&root)
    );
    let warning = warning.as_str();
    let (code, _, err) = run(&["-s", "-o", "-", "warn.adoc"]);
    assert_eq!((code, err.as_str()), (0, warning));
    let (code, _, err) = run(&["--failure-level", "WARN", "-s", "-o", "-", "warn.adoc"]);
    assert_eq!((code, err.as_str()), (1, warning));
    let (code, _, err) = run(&[
        "-q",
        "--failure-level",
        "warning",
        "-s",
        "-o",
        "-",
        "warn.adoc",
    ]);
    assert_eq!((code, err.as_str()), (1, ""));
    let (code, _, err) = run(&["--failure-level", "ERROR", "-s", "-o", "-", "warn.adoc"]);
    assert_eq!((code, err.as_str()), (0, warning));
    let (code, _, err) = run(&["-v", "-s", "-o", "-", "warn.adoc"]);
    assert_eq!(code, 0);
    assert_eq!(
        err,
        format!("{warning}adoctra: info: possible invalid reference: nope\n")
    );
    // Several inputs, a glob for a name that is no file, -R keeping the
    // directories below the source root in -D, and -t on stderr.
    let (code, _, err) = run(&[
        "-s",
        "-t",
        "-R",
        ".",
        "-D",
        "out",
        "warn.adoc",
        "sub/*.adoc",
    ]);
    assert_eq!(code, 0);
    for file in ["out/warn.html", "out/sub/b.html", "out/sub/c.html"] {
        assert!(root.join(file).is_file(), "{file}");
    }
    assert_eq!(err.matches("Input file: ").count(), 3, "{err}");
    assert!(
        err.contains("  Total time (read, parse and convert): "),
        "{err}"
    );
    // A `-` among other inputs warns and is skipped.
    let (code, _, err) = run(&["-s", "-D", "out2", "sub/b.adoc", "-"]);
    assert_eq!(code, 0);
    assert!(err.contains("extra arguments detected"), "{err}");
    assert!(root.join("out2/b.html").is_file());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn cli_decodes_a_utf16_bom_input_and_fails_on_malformed_input_like_ruby() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let root = std::env::temp_dir().join(format!("adoctra-cli-input-bom-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let utf16 = |little: bool, text: &str| {
        let mut bytes = if little {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        for unit in text.encode_utf16() {
            bytes.extend(if little {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            });
        }
        bytes
    };
    let run = |args: &[&str], stdin: &[u8]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .current_dir(&root)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin).unwrap();
        let output = child.wait_with_output().unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let text = "= Тест\n\n*жир* текст.\n";
    for little in [true, false] {
        std::fs::write(root.join("u.adoc"), utf16(little, text)).unwrap();
        let (code, html, stderr) = run(&["u.adoc", "-s", "--stdout"], b"");
        assert_eq!((code, stderr.as_str()), (Some(0), ""));
        assert!(html.contains("<strong>жир</strong> текст."), "{html}");
        let (code, html, _) = run(&["-", "-s", "--stdout"], &utf16(little, text));
        assert_eq!(code, Some(0));
        assert!(html.contains("<strong>жир</strong>"), "{html}");
        let (code, json, _) = run(&["u.adoc", "--to", "json", "--stdout"], b"");
        assert_eq!(code, Some(0));
        assert!(json.contains("\"value\":\"жир\""), "{json}");
        // Diagnostics count lines and Unicode columns of the decoded text.
        let warned = format!("{text}\n=== Глубоко\n");
        std::fs::write(root.join("w.adoc"), utf16(little, &warned)).unwrap();
        let (code, _, stderr) = run(&["w.adoc", "-s", "-o", "/dev/null"], b"");
        assert_eq!(code, Some(0));
        assert!(
            stderr.contains("w.adoc:5: warning: section title out of sequence"),
            "{stderr}"
        );
        let (_, _, stderr) = run(
            &["w.adoc", "-s", "--stdout", "--diagnostics", "editor"],
            b"",
        );
        assert!(stderr.contains("w.adoc:5:1"), "{stderr}");
    }
    let message = "Failed to load AsciiDoc document - \
                   source is either binary or contains invalid Unicode data";
    std::fs::write(root.join("bad.adoc"), b"= T\n\nText \xff.\n").unwrap();
    let mut odd = utf16(true, "= T\n");
    odd.push(0);
    std::fs::write(root.join("odd.adoc"), odd).unwrap();
    for name in ["bad.adoc", "odd.adoc"] {
        let (code, stdout, stderr) = run(&[name, "-o", "out.html"], b"");
        assert_eq!(code, Some(1));
        assert!(stdout.is_empty());
        let path = root.join(name);
        let expected = format!("adoctra: FAILED: {}: {message}\n", path.display());
        let resolved = format!("adoctra: FAILED: {}: {message}\n", ruby_path(&path));
        assert!(stderr == expected || stderr == resolved, "{stderr}");
        assert!(!root.join("out.html").exists());
    }
    let (code, stdout, stderr) = run(&["-", "-s"], b"Text \xff.\n");
    assert_eq!(code, Some(1));
    assert!(stdout.is_empty());
    assert_eq!(stderr, format!("adoctra: FAILED: <stdin>: {message}\n"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_base_dir_need_not_contain_the_input_and_write_errors_read_like_ruby() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-base-dir-{}", std::process::id()));
    std::fs::create_dir_all(root.join("sub")).unwrap();
    // Resolve Windows short names and macOS symlinks before the child
    // expands a relative -B against its working directory.
    let root = adoctra_host::canonicalize(&root).unwrap();
    std::fs::write(
        root.join("a.adoc"),
        "{docdir}\n\ninclude::other.adoc[]\n\ninclude::sub/b.adoc[]\n",
    )
    .unwrap();
    std::fs::write(root.join("other.adoc"), "root other").unwrap();
    std::fs::write(root.join("sub/other.adoc"), "sub other").unwrap();
    let canonical = ruby_path(&root);
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    // Ruby reads the input by its path; `-B` becomes docdir, the include
    // base and the jail, whether it is a sibling or does not exist.
    for safe in ["safe", "unsafe"] {
        let (code, html, stderr) = run(&["-S", safe, "-B", "sub", "-s", "-o", "-", "a.adoc"]);
        assert_eq!(code, Some(0), "{stderr}");
        assert!(html.contains("sub other"), "{html}");
        assert!(!html.contains("root other"), "{html}");
        assert!(
            stderr.contains(&format!(
                "include file not found: {canonical}/sub/sub/b.adoc"
            )),
            "{stderr}"
        );
        let (code, html, _) = run(&["-S", safe, "-B", "nope", "-s", "-o", "-", "a.adoc"]);
        assert_eq!(code, Some(0));
        assert!(html.contains("/nope</p>"), "{html}");
        assert!(html.contains("Unresolved directive in a.adoc - include::other.adoc[]"));
    }
    // Errors creating the output read like Ruby's SystemCallError. The
    // text before `@` is the system's: on Windows it is the localized
    // message of another error code (Ruby prints the C runtime's `Permission
    // denied` there), a known difference, so only the shape is checked.
    let (code, _, stderr) = run(&["-S", "safe", "-s", "-o", "sub", "a.adoc"]);
    assert_eq!(code, Some(1));
    let failure = stderr.lines().last().unwrap_or_default();
    assert!(failure.contains(" @ rb_sysopen - "), "{stderr}");
    if cfg!(unix) {
        assert!(
            failure.starts_with("adoctra: Is a directory @ rb_sysopen - "),
            "{stderr}"
        );
    }
    assert!(failure.ends_with("/sub"), "{stderr}");
    let (code, _, stderr) = run(&["-S", "safe", "-s", "-D", "other.adoc/x", "a.adoc"]);
    assert_eq!(code, Some(1));
    let failure = stderr.lines().last().unwrap_or_default();
    assert!(failure.contains(" @ dir_s_mkdir - "), "{stderr}");
    if cfg!(unix) {
        assert!(
            failure.starts_with("adoctra: File exists @ dir_s_mkdir - "),
            "{stderr}"
        );
    }
    assert!(failure.ends_with("/other.adoc"), "{stderr}");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cli_writes_docx_next_to_the_input_and_prints_its_warnings() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-docx-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let source = root.join("doc.adoc");
    std::fs::write(
        &source,
        "= Title\n\ntext\n\nimage::missing.png[]\n\nimage::pic.png[]\n",
    )
    .unwrap();
    // An image beside the document is read through the CLI's resources.
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    png.extend_from_slice(&[0, 0, 0, 8, 0, 0, 0, 4, 8, 6, 0, 0, 0]);
    std::fs::write(root.join("pic.png"), &png).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
        .arg(&source)
        .args(["--to", "docx"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "adoctra: warning: image not found or unreadable: missing.png\n"
    );
    let bytes = std::fs::read(root.join("doc.docx")).unwrap();
    // A zip whose first entry is the OPC content types, unmodified by the
    // text-output newline handling.
    assert_eq!(&bytes[..4], b"PK\x03\x04");
    assert_eq!(&bytes[30..49], b"[Content_Types].xml");
    assert!(bytes
        .windows(b"word/media/image1.png".len())
        .any(|w| w == b"word/media/image1.png"));
    // The same bytes on stdout.
    let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
        .arg(&source)
        .args(["--to", "docx", "-o", "-"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, bytes);
    std::fs::remove_dir_all(root).unwrap();
}

/// Regression: an absolute `-o` in the host's own form (on Windows
/// `C:\dir\a.docx`, with a drive and backslashes) is absolute, not a name
/// joined to the document's directory; safe mode reports it outside the
/// jail, unsafe mode writes there (Ruby's PathResolver).
#[test]
fn cli_absolute_output_paths_use_the_host_form() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-abs-out-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("docs")).unwrap();
    std::fs::create_dir_all(root.join("elsewhere")).unwrap();
    std::fs::write(root.join("docs/a.adoc"), "x").unwrap();
    let target = root.join("elsewhere").join("a.html");
    let target_text = target.to_str().unwrap();
    let run = |safe: &str| {
        Command::new(env!("CARGO_BIN_EXE_adoctra"))
            .current_dir(root.join("docs"))
            .args(["a.adoc", "-s", "-S", safe, "-o", target_text])
            .output()
            .unwrap()
    };
    let output = run("safe");
    assert_eq!(output.status.code(), Some(1));
    let err = String::from_utf8(output.stderr).unwrap();
    assert!(
        err.starts_with(&format!(
            "adoctra: to_dir {target_text} is outside of jail: "
        )),
        "{err}"
    );
    assert!(!root
        .join("docs")
        .read_dir()
        .unwrap()
        .any(|entry| { entry.unwrap().file_name() != "a.adoc" }));
    let output = run("unsafe");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "<p>x</p>");
    std::fs::remove_dir_all(root).unwrap();
}

/// Regression: with `-o` in another directory, a diagram's image is written
/// there (Ruby's `imagesoutdir`), and DOCX embeds it from there instead of
/// warning "image not found or unreadable" (asciidoctor-pdf's `data-uri`).
/// A QR code needs no tool or server.
#[test]
fn cli_docx_embeds_diagrams_written_to_another_output_directory() {
    use std::process::Command;
    let root = std::env::temp_dir().join(format!("adoctra-cli-docx-diag-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("doc/part")).unwrap();
    std::fs::write(
        root.join("doc/main.adoc"),
        "= T\n:imagesdir: img\n\ninclude::part/a.adoc[]\n",
    )
    .unwrap();
    std::fs::write(
        root.join("doc/part/a.adoc"),
        "[qrcode, code, png]\n----\nhello\n----\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_adoctra"))
        .current_dir(root.join("doc"))
        .args([
            "-r",
            "asciidoctor-diagram",
            "-S",
            "unsafe",
            "-b",
            "docx",
            "-o",
        ])
        .arg(root.join("out").join("a.docx"))
        .arg("main.adoc")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    let png = std::fs::read(root.join("out/img/code.png")).unwrap();
    let docx = std::fs::read(root.join("out/a.docx")).unwrap();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(docx)).unwrap();
    let mut media = archive.by_name("word/media/image1.png").unwrap();
    let mut embedded = Vec::new();
    std::io::Read::read_to_end(&mut media, &mut embedded).unwrap();
    assert_eq!(embedded, png);
    drop(media);
    std::fs::remove_dir_all(root).unwrap();
}
