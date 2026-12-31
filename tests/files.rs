//! The command as a user runs it. What comes out has to work in the app: every
//! placeholder, tag and message keeps its syntax, and every text is changed.

use std::process::Command;

const PRESETS: [&str; 5] = ["default", "layout", "charset", "rtl", "full"];

fn pseudo(name: &str, content: &str, preset: &str) -> String {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, content).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_i18n-pseudo"))
        .arg(&path)
        .args(["--preset", preset])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// One text through a JSON file
fn pseudo_text(text: &str, preset: &str) -> String {
    let json = pseudo(
        "en.json",
        &serde_json::json!({ "k": text }).to_string(),
        preset,
    );
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    parsed["k"].as_str().unwrap().to_string()
}

#[test]
fn placeholders_are_kept_in_every_syntax() {
    let cases = [
        ("%s and %s, %d of %d", vec!["%s", "%s", "%d", "%d"]),
        ("%lld files, %.2f km, %05d", vec!["%lld", "%.2f", "%05d"]),
        (
            "%1$lld of %2$@, %ld %i %u",
            vec!["%1$lld", "%2$@", "%ld", "%i", "%u"],
        ),
        ("%#@files@ left, %arg days", vec!["%#@files@", "%arg"]),
        ("%(name)s has %(count)d", vec!["%(name)s", "%(count)d"]),
        (
            "%status% done, %user.name%",
            vec!["%status%", "%user.name%"],
        ),
        ("%1 of %L2 in %n files", vec!["%1", "%L2", "%n"]),
        (
            "{name} and {name}, {user.first}",
            vec!["{name}", "{name}", "{user.first}"],
        ),
        (
            "{0:N2} {price, number} {} of {}",
            vec!["{0:N2}", "{price, number}", "{}", "{}"],
        ),
        (
            "{{count}} {{ name }} {{value, number}}",
            vec!["{{count}}", "{{ name }}", "{{value, number}}"],
        ),
        (
            "%{name} #{x} ${applicationName}",
            vec!["%{name}", "#{x}", "${applicationName}"],
        ),
        (
            "$t(common.title) or @:common.title now",
            vec!["$t(common.title)", "@:common.title"],
        ),
        (
            "[[name]] :count items of :total",
            vec!["[[name]]", ":count", ":total"],
        ),
        (
            "<a href=\"x\">link</a> &amp; <br/> &#8364;",
            vec!["<a href=\"x\">", "</a>", "&amp;", "<br/>", "&#8364;"],
        ),
    ];
    for preset in PRESETS {
        for (text, placeholders) in &cases {
            let result = pseudo_text(text, preset);
            let mut rest = result.as_str();
            for placeholder in placeholders {
                let Some((_, after)) = rest.split_once(placeholder) else {
                    panic!("{preset}: {placeholder} is lost in {result}");
                };
                rest = after;
            }
            assert_ne!(result, *text, "{preset}");
        }
    }
}

#[test]
fn icu_messages_keep_their_syntax_and_get_pseudo_texts() {
    let text = "Hi {name}: {count, plural, =0 {no files} one {# file in {folder}} other {# files in {folder}}}, {sex, select, male {his} other {their}} own";
    for preset in PRESETS {
        let result = pseudo_text(text, preset);
        let mut rest = result.as_str();
        for part in [
            "{name}",
            "{count, plural, =0 {",
            "} one {",
            "#",
            "{folder}",
            "} other {",
            "#",
            "{folder}",
            "}}",
            "{sex, select, male {",
            "} other {",
            "}}",
        ] {
            let Some((_, after)) = rest.split_once(part) else {
                panic!("{preset}: {part} is lost in {result}");
            };
            rest = after;
        }
    }
    let result = pseudo_text(text, "default");
    for original in ["files", "his", "their", "own"] {
        assert!(
            !result.contains(original),
            "{original} is not changed in {result}"
        );
    }
}

#[test]
fn icons_are_not_taken_for_placeholders() {
    // Icon fonts use the same private characters.
    let result = pseudo_text("\u{e000} {name} \u{f8ff}", "default");
    assert_eq!(result, "[\u{e000} {name} \u{f8ff}]");
}

#[test]
fn a_file_without_translations_gets_pseudo_translations() {
    let files = [
        ("messages.pot", "msgid \"\"\nmsgstr \"Language: \\n\"\n\nmsgid \"Save\"\nmsgstr \"\"\n\nmsgid \"%d file\"\nmsgid_plural \"%d files\"\nmsgstr[0] \"\"\nmsgstr[1] \"\"\n"),
        ("messages.xlf", r#"<xliff version="1.2" xmlns="urn:oasis:names:tc:xliff:document:1.2"><file source-language="en" datatype="plaintext" original="a"><body><trans-unit id="1"><source>Save</source></trans-unit></body></file></xliff>"#),
        ("messages2.xlf", r#"<xliff version="2.0" xmlns="urn:oasis:names:tc:xliff:document:2.0" srcLang="en"><file id="f"><unit id="1"><segment><source>Save</source></segment></unit></file></xliff>"#),
        ("app.ts", r#"<!DOCTYPE TS><TS version="2.1"><context><name>A</name><message><source>Save</source><translation type="unfinished"></translation></message></context></TS>"#),
    ];
    for (name, content) in files {
        let result = pseudo(name, content, "default");
        assert!(
            result.contains("Save") && result.contains("[Šáṽé]"),
            "{name}: {result}"
        );
        if name.ends_with(".pot") {
            assert!(result.contains("msgstr[1] \"[%d ƒíľéš]\""), "{result}");
        }
    }
    // What is translated already is changed as it is.
    let german = "msgid \"\"\nmsgstr \"Language: de\\n\"\n\nmsgid \"Save\"\nmsgstr \"Sichern\"\n";
    assert!(pseudo("de.po", german, "default").contains("msgstr \"[Šíçĥéŕñ]\""));
}

#[test]
fn tags_in_xml_files_are_kept() {
    let xliff = r#"<xliff version="1.2" xmlns="urn:oasis:names:tc:xliff:document:1.2"><file source-language="en" datatype="plaintext" original="a"><body><trans-unit id="1"><source>Hi <x id="INTERPOLATION" equiv-text="{{name}}"/>, <g id="2">save</g></source></trans-unit></body></file></xliff>"#;
    let result = pseudo("messages.xlf", xliff, "default");
    let target = r#"<target>[Ĥí <x id="INTERPOLATION" equiv-text="{{name}}"/>, <g id="2">šáṽé</g>]</target>"#;
    assert!(result.contains(target), "{result}");

    let android = "<resources xmlns:xliff=\"urn:oasis:names:tc:xliff:document:1.2\"><string name=\"a\">Don\\'t <b>stop</b> <xliff:g id=\"n\">%1$s</xliff:g></string><string name=\"b\">it\\'s &lt;b&gt;</string><plurals name=\"c\"><item quantity=\"other\">%d <i>days</i></item></plurals></resources>";
    let result = pseudo("strings.xml", android, "default");
    for text in [
        "[Ðóñ\\'ť <b>šťóþ</b> <xliff:g id=\"n\">%1$s</xliff:g>]",
        "[íť\\'š &lt;b&gt;]",
        "[%d <i>ðáýš</i>]",
    ] {
        assert!(result.contains(text), "{text} is missing in {result}");
    }
}

#[test]
fn a_catalog_is_changed_for_every_device() {
    let unit =
        |text: &str| serde_json::json!({"stringUnit": {"state": "translated", "value": text}});
    let catalog = serde_json::json!({"sourceLanguage": "en", "version": "1.0", "strings": {
        "tap": {"localizations": {"en": {"variations": {"device": {"mac": unit("Click"), "other": unit("Tap")}}}, "de": unit("Tippen")}},
        "%lld files": {"localizations": {"en": {"variations": {"plural": {"one": unit("%lld file"), "other": unit("%lld files")}}}}}
    }});
    let result = pseudo("Localizable.xcstrings", &catalog.to_string(), "default");
    for text in [
        "[Çľíçƙ]",
        "[Ťáþ]",
        "[%lld ƒíľé]",
        "[%lld ƒíľéš]",
        "\"Tippen\"",
    ] {
        assert!(result.contains(text), "{text} is missing in {result}");
    }
}

#[test]
fn a_table_does_not_lose_its_other_languages_without_a_word() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("texts.csv");
    let table = "key,en,de\nsave,Save,Sichern\n";
    std::fs::write(&path, table).unwrap();
    let run = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_i18n-pseudo"));
        command.arg(&path).args(args).output().unwrap()
    };

    let output = run(&[]);
    let warning = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && warning.contains("de"),
        "{warning}"
    );
    // The file itself is not replaced with less than it had.
    let output = run(&["--in-place", "--no-backup"]);
    assert!(!output.status.success());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), table);
}

#[test]
fn names_with_dots_are_kept() {
    // The app looks for "Sign in now." as it is.
    let file = r#"{"Sign in now.": "Sign in now.", "home.title": "Home", "menu": {"a": ["b"]}}"#;
    let result: serde_json::Value =
        serde_json::from_str(&pseudo("en.json", file, "default")).unwrap();
    assert_eq!(result["Sign in now."], "[Šíǵñ íñ ñóẃ.]");
    assert_eq!(result["home.title"], "[Ĥóɱé]");
    assert_eq!(result["menu"]["a"][0], "[ƀ]");
}

#[test]
fn a_markdown_document_keeps_its_structure() {
    let guide = "---\ntitle: Guide\n---\n\nRead me.\n\n# Getting started (v2)\n\nRead *this* first,  \nthen [the guide](https://a.b/c?d=e \"Guide\") at https://a.b.\n\n- One `npm i app`\n  1. Two\n- [x] Done\n\n> Note\n\n| Name | Size |\n|:---|---|\n| Big | 5 |\n\n---\n\n```sh\n# install\nnpm i\n```\n\n[ref]: https://a.b\n\n## FAQ\n";
    let written = pseudo("a.md", guide, "default");
    assert_eq!(
        written,
        "---\ntitle: Guide\n---\n\n[Ŕéáð ɱé.]\n\n# [Ǵéťťíñǵ šťáŕťéð (ṽ2)]\n\n[Ŕéáð *ťĥíš* ƒíŕšť,]  \n[ťĥéñ [ťĥé ǵúíðé](https://a.b/c?d=e \"Guide\") áť https://a.b.]\n\n- [Óñé `npm i app`]\n  1. [Ťẃó]\n- [x] [Ðóñé]\n\n> [Ñóťé]\n\n| [Ñáɱé] | [Šížé] |\n|:---|---|\n| [Ɓíǵ] | 5 |\n\n---\n\n```sh\n# install\nnpm i\n```\n\n[ref]: https://a.b\n\n## [ƑÁꝖ]\n"
    );
}
