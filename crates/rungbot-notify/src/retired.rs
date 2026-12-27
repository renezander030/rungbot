//! Settings an older config may still carry for the Telegram channel, which rungbot 0.9.0
//! removed. They are accepted, ignored and named in one warning, so an old config keeps
//! running.

/// The warning for the ignored `keys`, or `None` when there are none. `has_channel` says
/// whether the config still names an email or webhook channel.
pub fn warning(keys: &[String], has_channel: bool) -> Option<String> {
    let names: Vec<String> = keys.iter().map(|k| format!("`{k}`")).collect();
    let verb = match names.len() {
        0 => return None,
        1 => "is",
        _ => "are",
    };
    let mut w = format!(
        "{} {verb} no longer used: rungbot sends no Telegram messages since 0.9.0",
        names.join(" and ")
    );
    if !has_channel {
        w.push_str("; no alert channel is set, add an email or webhook under `notify`");
    }
    Some(w)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_warning_names_every_key_and_a_missing_channel() {
        assert_eq!(warning(&[], false), None);
        let one = warning(&["notify.telegram".into()], true).unwrap();
        assert!(
            one.starts_with("`notify.telegram` is no longer used"),
            "{one}"
        );
        assert!(!one.contains("no alert channel"), "{one}");
        let two = warning(&["a".into(), "b".into()], false).unwrap();
        assert!(two.starts_with("`a` and `b` are no longer used"), "{two}");
        assert!(two.contains("no alert channel is set"), "{two}");
        assert!(!two.contains('\n'));
    }
}
