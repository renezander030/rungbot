use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn health_refuses_a_completion_timestamp_in_the_future() {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let root = std::env::temp_dir().join(format!(
        "health-clock-{}-{}",
        std::process::id(),
        now.as_nanos()
    ));
    std::fs::create_dir(&root).unwrap();
    let fixture = Fixture(root);
    let state = serde_json::to_string(&fixture.0).unwrap();
    let halt = serde_json::to_string(&fixture.0.join("HALT")).unwrap();
    std::fs::write(fixture.0.join("run.yaml"), format!("watchlist:\n  AAA: a\nrouting:\n  AAA: binance AAAUSD USD\nstate_dir: {state}\nhalt_file: {halt}\n")).unwrap();
    for (timestamp, expected) in [(now.as_secs_f64() + 86400.0, 1), (now.as_secs_f64(), 0)] {
        std::fs::write(
            fixture.0.join("decisions.jsonl"),
            format!("{{\"ts\":{timestamp},\"kind\":\"run\",\"mode\":\"dry\"}}\n"),
        )
        .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_rungbot-exec"));
        command
            .env_clear()
            .env("HOME", &fixture.0)
            .env("RUNGBOT_OFFLINE", "1")
            .current_dir(&fixture.0);
        if let Some(value) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", value);
        }
        let output = command
            .args(["health", "--config", "run.yaml", "--json"])
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(doc["ok"], expected == 0);
        if expected == 1 {
            assert!(String::from_utf8_lossy(&output.stdout).contains("future"));
        }
    }
}
