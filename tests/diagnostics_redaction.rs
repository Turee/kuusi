use kuusi::{
    config::load_config_from_path,
    diagnostics::{redact_message, Redactor},
};
use std::{fs, path::Path};
use tempfile::tempdir;

const FAKE_SECRET: &str = "sk-test-secret-do-not-print";
const REDACTED: &str = "[REDACTED]";

#[test]
fn redactor_replaces_every_exact_known_secret_occurrence() {
    let redactor = Redactor::new([FAKE_SECRET]);

    let redacted = redactor.redact(&format!(
        "provider failed with {FAKE_SECRET}; retrying with {FAKE_SECRET}"
    ));

    assert_eq!(
        redacted,
        format!("provider failed with {REDACTED}; retrying with {REDACTED}")
    );
    assert!(!redacted.contains(FAKE_SECRET));
}

#[test]
fn redactor_ignores_empty_secrets_and_preserves_non_secret_text() {
    let redactor = Redactor::new(["", FAKE_SECRET]);

    let redacted = redactor.redact("safe prefix sk-test-secret-do-not-print suffix");
    let unchanged = Redactor::new([""]).redact("no configured secret here");

    assert_eq!(redacted, format!("safe prefix {REDACTED} suffix"));
    assert_eq!(unchanged, "no configured secret here");
}

#[test]
fn redactor_leaves_messages_without_known_secrets_unchanged() {
    let redactor = Redactor::new([FAKE_SECRET]);

    let message = "provider.api_key is required";

    assert_eq!(redactor.redact(message), message);
}

#[test]
fn helper_redacts_arbitrary_future_provider_messages() {
    let message = format!("upstream rejected Authorization: Bearer {FAKE_SECRET}");

    let redacted = redact_message(&message, [FAKE_SECRET]);

    assert_eq!(
        redacted,
        format!("upstream rejected Authorization: Bearer {REDACTED}")
    );
    assert!(!redacted.contains(FAKE_SECRET));
}

#[test]
fn config_validation_display_names_field_without_leaking_config_secret() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        &format!(
            r#"
            {{
              "provider": {{
                "base_url": "not a url containing {FAKE_SECRET}",
                "api_key": "{FAKE_SECRET}",
                "model": "test-model"
              }}
            }}
            "#
        ),
    );

    let error = load_config_from_path(&path).expect_err("invalid base_url should fail");
    let display = error.to_string();

    assert!(
        display.contains("provider.base_url"),
        "display should identify the safe field path: {display}"
    );
    assert!(
        display.contains("must be a valid http:// or https:// URL"),
        "display should identify the safe validation reason: {display}"
    );
    assert!(
        !display.contains(FAKE_SECRET),
        "display must not leak the fake key: {display}"
    );
}

fn write_config(path: &Path, contents: &str) {
    fs::write(path, contents).expect("config fixture should be written");
}
