use rungbot_core::yaml;

#[test]
fn scalar_values_cannot_have_indented_children() {
    for text in [
        "section:\n  name: value\n    hidden: value\n",
        "name: value\n  hidden: value\n",
        "name: value\r\n  hidden: value\r\n",
    ] {
        let error = yaml::parse(text).expect_err("scalar children must be refused");
        assert!(error.contains("line") && error.contains("indent"), "{error}");
    }
    let value = yaml::parse("section:\n  name: value\n  sibling: value\n").unwrap();
    assert!(value.get("section").unwrap().get("sibling").is_some());
}
