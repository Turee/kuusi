use assert_cmd::Command;
use predicates::prelude::*;
use std::{fs, path::Path};
use tempfile::{tempdir, TempDir};

const FAKE_SECRET: &str = "sk-test-secret-do-not-print";

fn kuusi() -> Command {
    Command::cargo_bin("kuusi").expect("kuusi binary should build")
}

#[test]
fn index_with_valid_default_config_reports_project_root_without_claiming_indexing() {
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), valid_config_without_parallelism());

    let output = kuusi()
        .arg("index")
        .env("HOME", home.path())
        .current_dir(project.path())
        .assert()
        .success()
        .stderr(predicate::str::is_empty())
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8(output).expect("stdout should be UTF-8");
    let project_root = project.path().display().to_string();

    assert!(
        stdout.contains("startup complete"),
        "stdout should report startup completion honestly: {stdout}"
    );
    assert!(
        stdout.contains("configuration loaded"),
        "stdout should report config-loaded state: {stdout}"
    );
    assert!(
        stdout.contains(&project_root),
        "stdout should name project root {project_root}: {stdout}"
    );
    for forbidden in ["discovered", "provider call", "generated", "indexed"] {
        assert!(
            !stdout.to_lowercase().contains(forbidden),
            "startup output must not claim future work `{forbidden}`: {stdout}"
        );
    }
    assert_no_header_files(project.path());
}

#[test]
fn index_with_missing_config_fails_before_project_output() {
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    let expected_config_path = default_config_path(home.path());

    let output = run_index_failure(&home, &project);

    assert!(
        output.stdout.is_empty(),
        "config failures should not print stdout: {}",
        output.stdout
    );
    assert!(
        output.stderr.contains("configuration file not found"),
        "stderr should explain missing config: {}",
        output.stderr
    );
    assert!(
        output
            .stderr
            .contains(&expected_config_path.display().to_string()),
        "stderr should name config path {}: {}",
        expected_config_path.display(),
        output.stderr
    );
    assert_no_header_files(project.path());
}

#[test]
fn index_with_malformed_config_json_fails_with_location_without_contents() {
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(
        home.path(),
        &format!(r#"{{ "provider": {{ "api_key": "{FAKE_SECRET}", "model": "test-model" "#),
    );

    let output = run_index_failure(&home, &project);

    assert!(
        output.stdout.is_empty(),
        "stdout should be empty on failure"
    );
    assert!(
        output.stderr.contains("not valid JSON"),
        "stderr should identify JSON syntax: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("line") && output.stderr.contains("column"),
        "stderr should include parser location: {}",
        output.stderr
    );
    assert_no_secret_leak(&output);
    assert_no_header_files(project.path());
}

#[test]
fn index_with_invalid_base_url_fails_with_field_specific_redacted_error() {
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(
        home.path(),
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

    let output = run_index_failure(&home, &project);

    assert!(
        output.stdout.is_empty(),
        "stdout should be empty on failure"
    );
    assert!(
        output.stderr.contains("provider.base_url"),
        "stderr should name invalid field: {}",
        output.stderr
    );
    assert!(
        output
            .stderr
            .contains("must be a valid http:// or https:// URL"),
        "stderr should name validation reason: {}",
        output.stderr
    );
    assert_no_secret_leak(&output);
    assert_no_header_files(project.path());
}

#[test]
fn index_with_empty_api_key_fails_with_field_specific_error() {
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(
        home.path(),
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

    let output = run_index_failure(&home, &project);

    assert!(
        output.stdout.is_empty(),
        "stdout should be empty on failure"
    );
    assert!(
        output.stderr.contains("provider.api_key"),
        "stderr should name empty api_key field: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("must not be empty"),
        "stderr should name empty-field reason: {}",
        output.stderr
    );
}

#[test]
fn index_with_empty_model_fails_with_field_specific_error() {
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(
        home.path(),
        &format!(
            r#"
            {{
              "provider": {{
                "base_url": "https://llm.example.test/v1",
                "api_key": "{FAKE_SECRET}",
                "model": "   "
              }}
            }}
            "#
        ),
    );

    let output = run_index_failure(&home, &project);

    assert!(
        output.stdout.is_empty(),
        "stdout should be empty on failure"
    );
    assert!(
        output.stderr.contains("provider.model"),
        "stderr should name empty model field: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("must not be empty"),
        "stderr should name empty-field reason: {}",
        output.stderr
    );
    assert_no_secret_leak(&output);
}

#[test]
fn index_rejects_unsupported_config_override_flag() {
    kuusi()
        .args(["index", "--config", "/tmp/kuusi.json"])
        .assert()
        .failure()
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::contains("unexpected argument '--config'")
                .or(predicate::str::contains("unrecognized option '--config'")),
        );
}

struct CommandOutput {
    stdout: String,
    stderr: String,
}

fn run_index_failure(home: &TempDir, project: &TempDir) -> CommandOutput {
    let output = kuusi()
        .arg("index")
        .env("HOME", home.path())
        .current_dir(project.path())
        .assert()
        .failure()
        .get_output()
        .clone();

    CommandOutput {
        stdout: String::from_utf8(output.stdout).expect("stdout should be UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr should be UTF-8"),
    }
}

fn write_default_config(home: &Path, contents: &str) {
    let path = default_config_path(home);
    fs::create_dir_all(path.parent().expect("config path should have parent"))
        .expect("config directory should be created");
    fs::write(path, contents).expect("config fixture should be written");
}

fn default_config_path(home: &Path) -> std::path::PathBuf {
    home.join(".config/kuusi/config.json")
}

fn valid_config_without_parallelism() -> &'static str {
    r#"
    {
      "provider": {
        "base_url": "https://llm.example.test/v1",
        "api_key": "sk-test-secret-do-not-print",
        "model": "test-model"
      }
    }
    "#
}

fn assert_no_secret_leak(output: &CommandOutput) {
    assert!(
        !output.stdout.contains(FAKE_SECRET),
        "stdout must not leak fake secret: {}",
        output.stdout
    );
    assert!(
        !output.stderr.contains(FAKE_SECRET),
        "stderr must not leak fake secret: {}",
        output.stderr
    );
}

fn assert_no_header_files(project: &Path) {
    let entries = fs::read_dir(project).expect("project directory should be readable");
    let header_files = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "h.md")
        })
        .map(|entry| entry.path().display().to_string())
        .collect::<Vec<_>>();

    assert!(
        header_files.is_empty(),
        "startup must not create header files: {header_files:?}"
    );
}
