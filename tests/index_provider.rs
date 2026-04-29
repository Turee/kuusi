use assert_cmd::Command;
use predicates::prelude::*;
use serde_json::{json, Value};
use std::{fs, path::Path};
use tempfile::tempdir;
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

const FAKE_SECRET: &str = "sk-test-secret-do-not-print";
const MODEL: &str = "test-model";

fn kuusi() -> Command {
    Command::cargo_bin("kuusi").expect("kuusi binary should build")
}

#[tokio::test]
async fn index_requests_provider_summaries_for_recognized_sources_and_directories() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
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
    write_default_config(home.path(), &provider_config(&server, Some(2)));
    write_project_file(project.path(), ".gitignore", "ignored.rs\n*.log\n");
    write_project_file(project.path(), "README.md", "project docs\n");
    write_project_file(project.path(), "src/main.rs", "fn main() {}\n");
    write_project_file(project.path(), "notes.txt", "operator notes\n");
    write_project_file(project.path(), "ignored.rs", "must not be sent\n");
    write_project_file(project.path(), "debug.log", "must not be sent\n");
    write_project_file(project.path(), "index.h.md", "generated root\n");
    write_project_file(project.path(), "src/main.rs.h.md", "generated leaf\n");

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
        "stdout should report recognized source count: {stdout}"
    );
    assert!(
        stdout.contains("provider summaries requested: 3"),
        "stdout should report requested provider count: {stdout}"
    );
    assert!(
        stdout.contains("provider summaries completed: 3"),
        "stdout should report completed provider count: {stdout}"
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

    let requests = provider_requests(&server).await;
    assert_eq!(
        requests.len(),
        5,
        "provider should receive three leaf requests plus two directory requests"
    );
    let request_bodies = requests
        .iter()
        .map(|request| {
            String::from_utf8(request.body.clone()).expect("request body should be UTF-8")
        })
        .collect::<Vec<_>>();
    let leaf_request_bodies = request_bodies
        .iter()
        .filter(|body| body.contains("Summarize this source file."))
        .cloned()
        .collect::<Vec<_>>();
    let directory_request_bodies = request_bodies
        .iter()
        .filter(|body| body.contains("Generate a directory navigation guide."))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(leaf_request_bodies.len(), 3);
    assert_eq!(directory_request_bodies.len(), 2);
    assert_body_mentions(&leaf_request_bodies, "Summarize this source file.");
    assert_body_mentions(&leaf_request_bodies, "README.md");
    assert_body_mentions(&leaf_request_bodies, "src/main.rs");
    assert_body_mentions(&leaf_request_bodies, "notes.txt");
    for forbidden in ["ignored.rs", "debug.log", "index.h.md", "src/main.rs.h.md"] {
        assert_body_omits(&leaf_request_bodies, forbidden);
    }
    assert_body_mentions(
        &directory_request_bodies,
        "Generate a directory navigation guide.",
    );
    assert_body_mentions(&directory_request_bodies, "Child: README.md.h.md");
    assert_body_mentions(&directory_request_bodies, "Child: notes.txt.h.md");
    assert_body_mentions(&directory_request_bodies, "Child: src/main.rs.h.md");
    assert_body_mentions(&directory_request_bodies, "Child: src/index.h.md");
    assert_body_mentions(&directory_request_bodies, "Mock summary");
    for forbidden in ["project docs", "fn main", "operator notes"] {
        assert_body_omits(&directory_request_bodies, forbidden);
    }
    for forbidden in [
        "ignored.rs",
        "debug.log",
        "generated root",
        "generated leaf",
    ] {
        assert_body_omits(&request_bodies, forbidden);
    }
    for request in requests {
        let body: Value = request
            .body_json()
            .expect("provider request body should be JSON");
        assert_eq!(body["model"], MODEL);
    }
    assert_header_files(
        project.path(),
        &[
            "index.h.md",
            "README.md.h.md",
            "notes.txt.h.md",
            "src/index.h.md",
            "src/main.rs.h.md",
        ],
    );
}

#[tokio::test]
async fn index_with_zero_sources_reports_zero_and_does_not_call_provider() {
    let server = MockServer::start().await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config(&server, None));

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
        stdout.contains("0 recognized source/text files discovered"),
        "stdout should report zero source count: {stdout}"
    );
    assert!(
        stdout.contains("provider summaries requested: 0"),
        "stdout should report zero requested summaries: {stdout}"
    );
    assert!(
        stdout.contains("provider summaries completed: 0"),
        "stdout should report zero completed summaries: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers generated: 0"),
        "stdout should report zero generated headers: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers skipped unchanged: 0"),
        "stdout should report zero skipped headers: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries requested: 0"),
        "stdout should report zero requested directory summaries: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries completed: 0"),
        "stdout should report zero completed directory summaries: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes generated: 0"),
        "stdout should report zero generated directory indexes: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes skipped unchanged: 0"),
        "stdout should report zero skipped directory indexes: {stdout}"
    );
    assert!(
        provider_requests(&server).await.is_empty(),
        "provider must not be contacted for an empty source set"
    );
    assert_no_header_files(project.path());
}

#[tokio::test]
async fn index_provider_failure_redacts_secret_and_does_not_claim_completion_or_write_files() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(500)
                .set_body_string(format!("upstream failed for bearer {FAKE_SECRET}")),
        )
        .expect(1)
        .mount(&server)
        .await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config(&server, None));
    write_project_file(
        project.path(),
        "src/lib.rs",
        "pub fn answer() -> u8 { 42 }\n",
    );

    let output = kuusi()
        .arg("index")
        .env("HOME", home.path())
        .current_dir(project.path())
        .assert()
        .failure()
        .get_output()
        .clone();
    let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");

    assert!(
        stdout.contains("provider summaries requested: 1"),
        "stdout should report the attempted stale leaf summary: {stdout}"
    );
    assert!(
        stdout.contains("provider summaries completed: 0"),
        "stdout should not claim the failed provider summary completed: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers generated: 0"),
        "stdout should not claim failed leaf generation: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries requested: 0"),
        "stdout should not attempt directory provider work after child leaf failure: {stdout}"
    );
    assert!(
        stdout.contains("failures: 3"),
        "stdout should report leaf, child directory block, and root block failures: {stdout}"
    );
    assert!(
        stderr.contains("provider returned non-success status 500"),
        "stderr should identify provider status failure: {stderr}"
    );
    assert!(
        stderr.contains("[REDACTED]"),
        "stderr should include a redacted marker for the upstream secret: {stderr}"
    );
    assert!(
        !stderr.contains(FAKE_SECRET),
        "stderr must not leak the configured API key: {stderr}"
    );
    assert!(
        !stderr.contains("pub fn answer"),
        "stderr must not leak source contents: {stderr}"
    );
    assert!(
        !stdout.contains("provider summaries completed: 1"),
        "stdout must not claim provider completion on failure: {stdout}"
    );
    assert_no_header_files(project.path());
}

#[tokio::test]
async fn index_success_creates_leaf_headers_and_directory_indexes() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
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
    write_default_config(home.path(), &provider_config(&server, None));
    write_project_file(project.path(), "src/lib.rs", "pub fn lib() {}\n");
    write_project_file(project.path(), "docs/guide.md", "# Guide\n");

    kuusi()
        .arg("index")
        .env("HOME", home.path())
        .current_dir(project.path())
        .assert()
        .success()
        .stderr(predicate::str::is_empty());

    assert_header_files(
        project.path(),
        &[
            "docs/guide.md.h.md",
            "docs/index.h.md",
            "index.h.md",
            "src/index.h.md",
            "src/lib.rs.h.md",
        ],
    );
}

async fn provider_requests(server: &MockServer) -> Vec<wiremock::Request> {
    server
        .received_requests()
        .await
        .expect("mock server should record provider requests")
        .into_iter()
        .filter(|request| request.url.path() == "/v1/chat/completions")
        .collect()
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

fn provider_config(server: &MockServer, parallelism: Option<usize>) -> String {
    let parallelism = parallelism
        .map(|value| format!(",\n        \"parallelism\": {value}"))
        .unwrap_or_default();
    format!(
        r#"
        {{
          "provider": {{
            "base_url": "{}/v1",
            "api_key": "{FAKE_SECRET}",
            "model": "{MODEL}"{}
          }}
        }}
        "#,
        server.uri(),
        parallelism
    )
}

fn default_config_path(home: &Path) -> std::path::PathBuf {
    home.join(".config/kuusi/config.json")
}

fn assert_body_mentions(bodies: &[String], expected: &str) {
    assert!(
        bodies.iter().any(|body| body.contains(expected)),
        "at least one provider request should mention `{expected}`; bodies: {bodies:?}"
    );
}

fn assert_body_omits(bodies: &[String], forbidden: &str) {
    assert!(
        bodies.iter().all(|body| !body.contains(forbidden)),
        "provider requests must not mention `{forbidden}`; bodies: {bodies:?}"
    );
}

fn assert_header_files(project: &Path, expected_relative_paths: &[&str]) {
    let expected = expected_relative_paths
        .iter()
        .map(|path| project.join(path).display().to_string())
        .collect::<std::collections::BTreeSet<_>>();
    let discovered = header_files(project)
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>();

    assert_eq!(
        discovered, expected,
        "project should contain exactly the expected header files"
    );
}

fn assert_no_header_files(project: &Path) {
    let header_files = header_files(project);
    assert!(
        header_files.is_empty(),
        "index must not create header files: {header_files:?}"
    );
}

fn header_files(project: &Path) -> Vec<String> {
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

    header_files.sort();
    header_files
}
