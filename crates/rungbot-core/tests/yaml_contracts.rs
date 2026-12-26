use rungbot_core::yaml;

#[test]
fn single_quoted_scalars_decode_doubled_apostrophes() {
    for (text, expected) in [
        ("name: 'it''s ready'\n", "it's ready"),
        (
            "name: 'it''s # still text' # comment\n",
            "it's # still text",
        ),
        ("name: '''quoted'''\n", "'quoted'"),
        (r#"name: 'C:\work\config.yaml'"#, r#"C:\work\config.yaml"#),
    ] {
        let value = yaml::parse(text).unwrap();
        assert_eq!(value.get("name").unwrap().as_str().unwrap(), expected);
    }
}

#[test]
fn double_quoted_scalars_decode_escapes() {
    for (text, expected) in [
        (r#"name: "first\tsecond""#, "first\tsecond"),
        (
            r#"name: "say \"hi\" # still text" # comment"#,
            "say \"hi\" # still text",
        ),
        (r#"name: "C:\\work\\config.yaml""#, "C:\\work\\config.yaml"),
        (r#"name: "\u0041\x42\U00000043""#, "ABC"),
        (
            r#"name: "\n\r\0\a\b\v\f\e\ \_/\N\L\P""#,
            "\n\r\0\u{7}\u{8}\u{b}\u{c}\u{1b} \u{a0}/\u{85}\u{2028}\u{2029}",
        ),
    ] {
        let value = yaml::parse(text).unwrap();
        assert_eq!(value.get("name").unwrap().as_str().unwrap(), expected);
    }
    for text in [
        r#"name: "bad\q""#,
        r#"name: "bad\uQQQQ""#,
        r#"name: "bad\uD800""#,
    ] {
        assert!(yaml::parse(text).is_err(), "{text}");
    }
}

#[test]
fn hashes_in_plain_scalars_are_preserved() {
    for (text, expected) in [
        ("name: value#suffix\n", "value#suffix"),
        ("name: don't truncate # comment\n", "don't truncate"),
        (
            "name: https://example.test/#part # comment\n",
            "https://example.test/#part",
        ),
        ("name: \"quoted#value\" # comment\n", "quoted#value"),
        ("name: 'quoted#value' # comment\n", "quoted#value"),
    ] {
        let value = yaml::parse(text).unwrap();
        assert_eq!(value.get("name").unwrap().as_str().unwrap(), expected);
    }
    assert!(yaml::parse("# note: ignored\nname: text # comment\n").is_ok());
}

#[test]
fn quoted_scalars_require_a_complete_value() {
    for text in [
        "name: \"unfinished\n",
        "name: 'unfinished\n",
        "name: \"closed\" trailing\n",
        "name: 'closed' trailing\n",
        "name: \"closed\"\"\n",
    ] {
        let error = yaml::parse(text).expect_err("malformed quotes must be refused");
        assert!(
            error.contains("line 1") && error.contains("quoted"),
            "{error}"
        );
    }
    assert!(yaml::parse("name: \"complete\" # comment\n").is_ok());
    assert!(yaml::parse("name: 'complete'\n").is_ok());
}

#[test]
fn tabs_cannot_indent_mapping_keys() {
    for text in ["section:\n\tname: value\n", "section:\n \tname: value\n"] {
        let error = yaml::parse(text).expect_err("tab indentation must be refused");
        assert!(error.contains("tab") && error.contains("line 2"), "{error}");
    }
    assert!(yaml::parse("name: first\tsecond\n").is_ok());
}

#[test]
fn siblings_require_consistent_indentation() {
    for text in [
        "section:\n  first: value\n second: value\n",
        "section:\n    nested:\n      leaf: value\n  misplaced: value\n",
        " first: value\nsecond: value\n",
    ] {
        let error = yaml::parse(text).expect_err("inconsistent indentation must fail");
        assert!(error.contains("indent"), "{error}");
    }
    assert!(yaml::parse("section:\n   first: value\n   second: value\n").is_ok());
    assert!(yaml::parse("one:\n  child: value\ntwo:\n    child: value\n").is_ok());
}

#[test]
fn scalar_values_cannot_have_indented_children() {
    for text in [
        "section:\n  name: value\n    hidden: value\n",
        "name: value\n  hidden: value\n",
        "name: value\r\n  hidden: value\r\n",
    ] {
        let error = yaml::parse(text).expect_err("scalar children must be refused");
        assert!(
            error.contains("line") && error.contains("indent"),
            "{error}"
        );
    }
    let value = yaml::parse("section:\n  name: value\n  sibling: value\n").unwrap();
    assert!(value.get("section").unwrap().get("sibling").is_some());
}
