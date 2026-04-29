use assert_cmd::Command;
use predicates::prelude::*;
use std::{fs, path::Path};
use tempfile::{tempdir, TempDir};
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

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
        stdout.contains("kuusi index complete"),
        "stdout should report index completion honestly: {stdout}"
    );
    assert!(
        stdout.contains("configuration loaded"),
        "stdout should report config-loaded state: {stdout}"
    );
    assert!(
        stdout.contains(&project_root),
        "stdout should name project root {project_root}: {stdout}"
    );
    assert!(
        stdout.contains("source discovery completed"),
        "stdout should report discovery completion: {stdout}"
    );
    assert!(
        stdout.contains("0 recognized source/text files discovered"),
        "empty project should report zero discovered sources: {stdout}"
    );
    assert!(
        stdout.contains("provider summaries requested: 0"),
        "empty project should report zero requested provider summaries: {stdout}"
    );
    assert!(
        stdout.contains("provider summaries completed: 0"),
        "empty project should report zero completed provider summaries: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers generated: 0"),
        "empty project should report zero generated leaf headers: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers skipped unchanged: 0"),
        "empty project should report zero unchanged skips: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries requested: 0"),
        "empty project should report zero requested directory summaries: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries completed: 0"),
        "empty project should report zero completed directory summaries: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes generated: 0"),
        "empty project should report zero generated directory indexes: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes skipped unchanged: 0"),
        "empty project should report zero skipped directory indexes: {stdout}"
    );
    for forbidden in ["provider call", "indexed"] {
        assert!(
            !stdout.to_lowercase().contains(forbidden),
            "startup output must not claim future work `{forbidden}`: {stdout}"
        );
    }
    assert_no_header_files(project.path());
}

#[tokio::test]
async fn index_with_valid_config_reports_discovered_source_count_without_listing_secrets_or_outputs(
) {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [
                {
                    "message": {
                        "content": "## Purpose\nMock summary.\n"
                    }
                }
            ]
        })))
        .expect(5)
        .mount(&server)
        .await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &valid_config_for_provider(&server));
    write_project_file(
        project.path(),
        ".gitignore",
        "ignored.rs\nignored-dir/\n*.log\n",
    );
    write_project_file(project.path(), ".ignore", "ignored-by-ignore.txt\n");
    write_project_file(project.path(), "README.md", "project docs\n");
    write_project_file(project.path(), "src/main.rs", "fn main() {}\n");
    write_project_file(project.path(), "notes.txt", "operator notes\n");
    write_project_file(project.path(), "ignored.rs", "must not be read\n");
    write_project_file(project.path(), "ignored-dir/lib.rs", "must not be read\n");
    write_project_file(
        project.path(),
        "ignored-by-ignore.txt",
        "must not be read\n",
    );
    write_project_file(project.path(), "debug.log", "must not be read\n");
    write_project_file(project.path(), "index.h.md", "generated root\n");
    write_project_file(project.path(), "docs/index.h.md", "generated nested\n");
    write_project_file(project.path(), "src/main.rs.h.md", "generated multi-dot\n");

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

    assert!(
        stdout.contains("3 recognized source/text files discovered"),
        "stdout should report only recognized non-ignored sources: {stdout}"
    );
    assert!(
        stdout.contains("source discovery completed"),
        "stdout should report discovery completion: {stdout}"
    );
    assert!(
        stdout.contains("provider summaries requested: 3"),
        "stdout should report provider requested count: {stdout}"
    );
    assert!(
        stdout.contains("provider summaries completed: 3"),
        "stdout should report provider completed count: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers generated: 3"),
        "stdout should report generated leaf headers: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers skipped unchanged: 0"),
        "stdout should report unchanged leaf-header skips: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries requested: 2"),
        "stdout should report requested directory summaries: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries completed: 2"),
        "stdout should report completed directory summaries: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes generated: 2"),
        "stdout should report generated directory indexes: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes skipped unchanged: 0"),
        "stdout should report skipped directory indexes: {stdout}"
    );
    for forbidden in [
        FAKE_SECRET,
        "project docs",
        "fn main",
        "operator notes",
        "must not be read",
        "generated root",
        "Mock summary",
        "README.md",
        "src/main.rs",
        "notes.txt",
    ] {
        assert!(
            !stdout.contains(forbidden),
            "stdout must stay count-level and safe; leaked `{forbidden}` in {stdout}"
        );
    }
}

#[test]
#[cfg(unix)]
fn index_routes_discovery_read_errors_to_stderr_without_source_contents() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), valid_config_without_parallelism());
    write_project_file(
        project.path(),
        "unreadable.rs",
        "must not leak from unreadable source\n",
    );
    let unreadable_path = project.path().join("unreadable.rs");
    let mut permissions = fs::metadata(&unreadable_path)
        .expect("unreadable fixture metadata should exist")
        .permissions();
    permissions.set_mode(0o000);
    fs::set_permissions(&unreadable_path, permissions)
        .expect("unreadable fixture permissions should be set");

    let output = run_index_failure(&home, &project);

    assert!(
        output.stdout.is_empty(),
        "stdout should be empty on discovery failure: {}",
        output.stdout
    );
    assert!(
        output
            .stderr
            .contains("failed to read source file for BLAKE3 hashing"),
        "stderr should identify discovery read operation: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("unreadable.rs"),
        "stderr should include safe file path context: {}",
        output.stderr
    );
    assert!(
        !output
            .stderr
            .contains("must not leak from unreadable source"),
        "stderr must not leak unreadable source contents: {}",
        output.stderr
    );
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

fn write_project_file(project: &Path, relative_path: &str, contents: &str) {
    let path = project.join(relative_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("project fixture parent should be created");
    }
    fs::write(path, contents).expect("project fixture should be written");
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

fn valid_config_for_provider(server: &MockServer) -> String {
    format!(
        r#"
        {{
          "provider": {{
            "base_url": "{}/v1",
            "api_key": "sk-test-secret-do-not-print",
            "model": "test-model"
          }}
        }}
        "#,
        server.uri()
    )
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
    let mut stack = vec![project.to_path_buf()];
    let mut header_files = Vec::new();

    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("project directory should be readable") {
            let entry = entry.expect("project directory entry should be readable");
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path
                .file_name()
                .and_then(|file_name| file_name.to_str())
                .is_some_and(|file_name| file_name == "index.h.md" || file_name.ends_with(".h.md"))
            {
                header_files.push(path.display().to_string());
            }
        }
    }

    assert!(
        header_files.is_empty(),
        "startup must not create header files: {header_files:?}"
    );
}
