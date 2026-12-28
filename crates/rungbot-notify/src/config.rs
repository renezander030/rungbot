//! The `notify:` block: which channels exist, and the one-call alert the watchers use.
//!
//! ```yaml
//! notify:
//!   email:
//!     from: alerts@example.com
//!     to: me@example.com
//!     api_key_env: RESEND_API_KEY          # the default
//!     api_key_file: ~/.config/resend.env   # optional fallback
//!   webhook:
//!     url: https://hooks.example/rungbot
//! ```
//!
//! Every block is optional. No secret is ever part of this struct.

use serde::Deserialize;

use crate::email::{EmailConfig, EmailMessage};
use crate::webhook::WebhookConfig;
use crate::NotifyError;

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notifier {
    #[serde(default)]
    pub email: Option<EmailConfig>,
    #[serde(default)]
    pub webhook: Option<WebhookConfig>,
}

/// Where an alert went, and whether that channel took it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delivery {
    /// `email`, or `webhook` when only a webhook is configured.
    pub channel: &'static str,
    pub ok: bool,
}

impl Delivery {
    /// The watchers' log line: `sent: email=True | <subject>`.
    pub fn log_line(&self, subject: &str) -> String {
        let ok = if self.ok { "True" } else { "False" };
        format!("sent: {}={ok} | {subject}", self.channel)
    }
}

impl Notifier {
    pub fn is_configured(&self) -> bool {
        self.email.is_some() || self.webhook.is_some()
    }

    /// Apply the `EMAIL_FROM` / `EMAIL_TO` environment overrides to the email block.
    pub fn with_env_overrides(mut self) -> Self {
        self.email = self.email.map(EmailConfig::with_env_overrides);
        self
    }

    /// Email `subject` + `text` (and HTML when given). `Misconfigured` without a block.
    pub fn email(&self, msg: &EmailMessage) -> Result<(), NotifyError> {
        match &self.email {
            Some(e) => e.send(msg),
            None => Err(NotifyError::Misconfigured(
                "no `email` notify channel configured".into(),
            )),
        }
    }

    /// The bot's `send_email`: `true` on success, the reason on stderr otherwise.
    pub fn send_email(&self, subject: &str, text: &str, html: Option<&str>) -> bool {
        let mut msg = EmailMessage::text(subject, text);
        msg.html = html.map(str::to_string);
        match self.email(&msg) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("{e}");
                false
            }
        }
    }

    pub fn webhook(&self, payload: &serde_json::Value) -> Result<(), NotifyError> {
        match &self.webhook {
            Some(w) => w.send(payload),
            None => Err(NotifyError::Misconfigured(
                "no `webhook` notify channel configured".into(),
            )),
        }
    }

    /// One alert to a person: by email, or to the webhook (`{"source", "subject", "text"}`)
    /// when no email is configured. The reason for a failure goes to stderr.
    pub fn alert(&self, subject: &str, text: &str) -> Delivery {
        self.deliver(subject, text, None)
    }

    /// [`Notifier::alert`] with an HTML part. Only email carries it; the webhook gets the
    /// text.
    pub fn deliver(&self, subject: &str, text: &str, html: Option<&str>) -> Delivery {
        if self.email.is_none() && self.webhook.is_some() {
            let sent = self.webhook(&serde_json::json!({
                "source": "rungbot",
                "subject": subject,
                "text": text,
            }));
            if let Err(e) = &sent {
                eprintln!("{e}");
            }
            return Delivery {
                channel: "webhook",
                ok: sent.is_ok(),
            };
        }
        Delivery {
            channel: "email",
            ok: self.send_email(subject, text, html),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_block_configures_nothing() {
        let n: Notifier = serde_json::from_str("{}").unwrap();
        assert!(!n.is_configured());
        assert_eq!(n, Notifier::default());
    }

    #[test]
    fn a_full_block_deserializes_with_defaults() {
        let n: Notifier = serde_json::from_str(
            r#"{"email": {"from": "a@example.com", "to": "b@example.com"},
                "webhook": {"url": "https://hooks.example/x"}}"#,
        )
        .unwrap();
        let e = n.email.as_ref().unwrap();
        assert_eq!(e.api_key_env, "RESEND_API_KEY");
        assert_eq!(e.timeout_s, 15);
        assert_eq!(e.api_key_file, None);
        assert_eq!(n.webhook.as_ref().unwrap().timeout_s, 20);
    }

    #[test]
    fn a_secret_in_the_config_is_rejected_not_silently_used() {
        // There is no field for a key; a pasted one is an error, not a stored secret.
        let r: Result<Notifier, _> =
            serde_json::from_str(r#"{"email": {"from": "a", "to": "b", "api_key": "k"}}"#);
        assert!(r.is_err());
    }

    #[test]
    fn an_alert_with_no_channels_is_delivered_nowhere() {
        let d = Notifier::default().alert("S", "T");
        assert!(!d.ok);
    }

    #[test]
    fn the_offline_switch_holds_for_alerts() {
        let _env = crate::testenv::EnvGuard::set(&[
            ("RUNGBOT_OFFLINE", Some("1")),
            ("RUNGBOT_NOTIFY_TEST_ALERT_KEY", Some("k")),
        ]);
        let mut e = EmailConfig::new("a@example.com", "b@example.com");
        e.api_key_env = "RUNGBOT_NOTIFY_TEST_ALERT_KEY".into();
        let n = Notifier {
            email: Some(e),
            webhook: Some(WebhookConfig::new("https://example.invalid")),
        };
        let refused = |channel| Delivery { channel, ok: false };
        assert_eq!(n.alert("S", "T"), refused("email"));
        let hook_only = Notifier {
            email: None,
            ..n.clone()
        };
        assert_eq!(hook_only.alert("S", "T"), refused("webhook"));
        assert!(matches!(
            n.webhook(&serde_json::json!({})),
            Err(NotifyError::Offline(_))
        ));
    }
}
