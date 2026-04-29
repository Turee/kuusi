use kuusi::{
    config::{default_config_path, load_config_from_path},
    KuusiError,
};
use std::{env, fs, path::Path};
use tempfile::tempdir;

#[test]
fn default_config_path_uses_home_config_kuusi_config_json() {
    let expected = Path::new(&env::var_os("HOME").expect("HOME should be set"))
        .join(".config/kuusi/config.json");

    assert_eq!(default_config_path(), expected);
}

#[test]
fn loads_valid_config_and_defaults_parallelism_to_four() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "https://llm.example.test/v1",
            "api_key": "sk-test-secret",
            "model": "test-model"
          }
        }
        "#,
    );

    let config = load_config_from_path(&path).expect("valid config should load");

    assert_eq!(
        config.provider.base_url.as_str(),
        "https://llm.example.test/v1"
    );
    assert_eq!(config.provider.api_key, "sk-test-secret");
    assert_eq!(config.provider.model, "test-model");
    assert_eq!(config.provider.parallelism.get(), 4);
    assert_eq!(config.provider.max_tokens.get(), 120_000);
    assert_eq!(config.provider.reasoning_effort, "medium");
}

#[test]
fn loads_valid_config_with_explicit_parallelism() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "http://localhost:11434/v1",
            "api_key": "sk-test-secret",
            "model": "test-model",
            "parallelism": 8
          }
        }
        "#,
    );

    let config = load_config_from_path(&path).expect("valid config should load");

    assert_eq!(config.provider.parallelism.get(), 8);
}

#[test]
fn missing_file_returns_path_only_not_found_error() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("missing.json");

    let error = load_config_from_path(&path).expect_err("missing file should fail");

    match &error {
        KuusiError::ConfigNotFound { path: error_path } => assert_eq!(error_path, &path),
        other => panic!("expected ConfigNotFound, got {other:?}"),
    }
    assert_display_mentions_path_without_secret(&error, &path, "sk-test-secret");
}

#[test]
fn empty_file_returns_invalid_json_without_contents() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(&path, "");

    let error = load_config_from_path(&path).expect_err("empty JSON should fail");

    match &error {
        KuusiError::ConfigInvalidJson {
            path: error_path, ..
        } => assert_eq!(error_path, &path),
        other => panic!("expected ConfigInvalidJson, got {other:?}"),
    }
    assert_display_mentions_path_without_secret(&error, &path, "sk-test-secret");
}

#[test]
fn malformed_json_returns_invalid_json_location_without_contents() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"{ "provider": { "api_key": "sk-test-secret", "model": "test-model" "#,
    );

    let error = load_config_from_path(&path).expect_err("malformed JSON should fail");

    match &error {
        KuusiError::ConfigInvalidJson {
            path: error_path,
            line,
            column,
            ..
        } => {
            assert_eq!(error_path, &path);
            assert!(*line > 0, "parser line should be present");
            assert!(*column > 0, "parser column should be present");
        }
        other => panic!("expected ConfigInvalidJson, got {other:?}"),
    }
    assert_display_mentions_path_without_secret(&error, &path, "sk-test-secret");
}

#[test]
fn missing_provider_field_is_field_specific() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(&path, r#"{}"#);

    let error = load_config_from_path(&path).expect_err("missing provider should fail");

    assert_validation_error(&error, &path, "provider", "object is required");
}

#[test]
fn missing_nested_provider_field_is_field_specific() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "https://llm.example.test/v1",
            "api_key": "sk-test-secret"
          }
        }
        "#,
    );

    let error = load_config_from_path(&path).expect_err("missing model should fail");

    assert_validation_error(&error, &path, "provider.model", "field is required");
    assert_display_mentions_path_without_secret(&error, &path, "sk-test-secret");
}

#[test]
fn wrong_provider_field_type_is_field_specific() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "https://llm.example.test/v1",
            "api_key": 123,
            "model": "test-model"
          }
        }
        "#,
    );

    let error = load_config_from_path(&path).expect_err("numeric api_key should fail");

    assert_validation_error(&error, &path, "provider.api_key", "must be a string");
}

#[test]
fn empty_strings_are_rejected_after_trimming() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "https://llm.example.test/v1",
            "api_key": "   ",
            "model": "test-model"
          }
        }
        "#,
    );

    let error = load_config_from_path(&path).expect_err("empty api_key should fail");

    assert_validation_error(&error, &path, "provider.api_key", "must not be empty");
}

#[test]
fn invalid_base_url_is_rejected_without_echoing_value() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "not a url with sk-test-secret",
            "api_key": "sk-test-secret",
            "model": "test-model"
          }
        }
        "#,
    );

    let error = load_config_from_path(&path).expect_err("invalid base_url should fail");

    assert_validation_error(
        &error,
        &path,
        "provider.base_url",
        "must be a valid http:// or https:// URL",
    );
    assert_display_mentions_path_without_secret(&error, &path, "not a url with sk-test-secret");
    assert_display_mentions_path_without_secret(&error, &path, "sk-test-secret");
}

#[test]
fn non_http_base_url_scheme_is_rejected() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "file:///tmp/sk-test-secret",
            "api_key": "sk-test-secret",
            "model": "test-model"
          }
        }
        "#,
    );

    let error = load_config_from_path(&path).expect_err("file scheme should fail");

    assert_validation_error(
        &error,
        &path,
        "provider.base_url",
        "must use the http:// or https:// scheme",
    );
    assert_display_mentions_path_without_secret(&error, &path, "file:///tmp/sk-test-secret");
}

#[test]
fn loads_valid_config_with_explicit_max_tokens() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "http://localhost:11434/v1",
            "api_key": "sk-test-secret",
            "model": "test-model",
            "max_tokens": 4096
          }
        }
        "#,
    );

    let config = load_config_from_path(&path).expect("valid config should load");

    assert_eq!(config.provider.max_tokens.get(), 4096);
}

#[test]
fn loads_valid_config_with_camel_case_max_tokens_alias() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "http://localhost:11434/v1",
            "api_key": "sk-test-secret",
            "model": "test-model",
            "maxTokens": 8192
          }
        }
        "#,
    );

    let config = load_config_from_path(&path).expect("valid config should load");

    assert_eq!(config.provider.max_tokens.get(), 8192);
}

#[test]
fn loads_valid_config_with_explicit_reasoning_effort() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "http://localhost:11434/v1",
            "api_key": "sk-test-secret",
            "model": "test-model",
            "reasoning_effort": "high"
          }
        }
        "#,
    );

    let config = load_config_from_path(&path).expect("valid config should load");

    assert_eq!(config.provider.reasoning_effort, "high");
}

#[test]
fn loads_valid_config_with_camel_case_reasoning_effort_alias() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "http://localhost:11434/v1",
            "api_key": "sk-test-secret",
            "model": "test-model",
            "reasoningEffort": "low"
          }
        }
        "#,
    );

    let config = load_config_from_path(&path).expect("valid config should load");

    assert_eq!(config.provider.reasoning_effort, "low");
}

#[test]
fn invalid_reasoning_effort_is_rejected_with_actionable_field_error() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "https://llm.example.test/v1",
            "api_key": "sk-test-secret",
            "model": "test-model",
            "reasoning_effort": "extreme"
          }
        }
        "#,
    );

    let error = load_config_from_path(&path).expect_err("invalid reasoning_effort should fail");

    assert_validation_error(
        &error,
        &path,
        "provider.reasoning_effort",
        "must be one of low, medium, or high",
    );
    assert_display_mentions_path_without_secret(&error, &path, "sk-test-secret");
}

#[test]
fn zero_parallelism_is_rejected_with_actionable_field_error() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "https://llm.example.test/v1",
            "api_key": "sk-test-secret",
            "model": "test-model",
            "parallelism": 0
          }
        }
        "#,
    );

    let error = load_config_from_path(&path).expect_err("zero parallelism should fail");

    assert_validation_error(
        &error,
        &path,
        "provider.parallelism",
        "must be greater than zero",
    );
    assert_display_mentions_path_without_secret(&error, &path, "sk-test-secret");
}

#[test]
fn zero_max_tokens_is_rejected_with_actionable_field_error() {
    let dir = tempdir().expect("tempdir should be created");
    let path = dir.path().join("config.json");
    write_config(
        &path,
        r#"
        {
          "provider": {
            "base_url": "https://llm.example.test/v1",
            "api_key": "sk-test-secret",
            "model": "test-model",
            "max_tokens": 0
          }
        }
        "#,
    );

    let error = load_config_from_path(&path).expect_err("zero max_tokens should fail");

    assert_validation_error(
        &error,
        &path,
        "provider.max_tokens",
        "must be greater than zero",
    );
    assert_display_mentions_path_without_secret(&error, &path, "sk-test-secret");
}

fn write_config(path: &Path, contents: &str) {
    fs::write(path, contents).expect("config fixture should be written");
}

fn assert_validation_error(
    error: &KuusiError,
    expected_path: &Path,
    expected_field: &'static str,
    expected_reason: &'static str,
) {
    match error {
        KuusiError::ConfigValidation {
            path,
            field,
            reason,
        } => {
            assert_eq!(path, expected_path);
            assert_eq!(*field, expected_field);
            assert_eq!(*reason, expected_reason);
        }
        other => panic!("expected ConfigValidation, got {other:?}"),
    }

    let display = error.to_string();
    assert!(
        display.contains(expected_field),
        "display should name field {expected_field}: {display}"
    );
    assert!(
        display.contains(expected_reason),
        "display should name reason {expected_reason}: {display}"
    );
}

fn assert_display_mentions_path_without_secret(error: &KuusiError, path: &Path, secret: &str) {
    let display = error.to_string();
    assert!(
        display.contains(&path.display().to_string()),
        "display should include path {}: {display}",
        path.display()
    );
    assert!(
        !display.contains(secret),
        "display must not include secret-bearing raw value {secret}: {display}"
    );
}
