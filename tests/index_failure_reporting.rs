use assert_cmd::Command;
use serde_json::Value;
use std::{fs, path::Path};
use tempfile::tempdir;
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

const FAKE_SECRET: &str = "sk-test-secret-do-not-print";
const MODEL: &str = "test-model";
const OK_MARKER: &str = "leaf-summary-marker:ok";

fn kuusi() -> Command {
    Command::cargo_bin("kuusi").expect("kuusi binary should build")
}

#[tokio::test]
async fn leaf_provider_failures_are_grouped_with_partial_success_and_redaction() {
    let server = MockServer::start().await;
    mock_leaf_provider_with_failures(&server, 3).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config_json(&server));
    write_project_file(project.path(), "ok.rs", "pub fn ok() {}\n");
    write_project_file(project.path(), "bad_a.rs", "pub fn bad_a() {}\n");
    write_project_file(project.path(), "bad_b.rs", "pub fn bad_b() {}\n");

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

    assert_count_level_stdout(
        &stdout,
        &[
            "3 recognized source/text files discovered",
            "provider summaries requested: 3",
            "provider summaries completed: 1",
            "leaf headers generated: 1",
            "leaf headers skipped unchanged: 0",
            "directory provider summaries requested: 0",
            "directory provider summaries completed: 0",
            "directory indexes generated: 0",
            "directory indexes skipped unchanged: 0",
            "failures: 3",
        ],
    );
    assert!(
        stderr.contains("kuusi index failed work:"),
        "stderr should include a failed-work section: {stderr}"
    );
    assert!(
        stderr.contains("phase: leaf-provider"),
        "stderr should group provider failures by phase: {stderr}"
    );
    assert!(
        stderr.contains("  - bad_a.rs: provider returned non-success status 500"),
        "stderr should include the first failed source path: {stderr}"
    );
    assert!(
        stderr.contains("  - bad_b.rs: provider returned non-success status 500"),
        "stderr should include the second failed source path: {stderr}"
    );
    assert!(
        stderr.contains("phase: directory-child-blocked"),
        "stderr should explain blocked downstream directory work: {stderr}"
    );
    assert!(
        stderr.contains("  - index.h.md: skipped directory index because child leaf header generation failed for bad_a.rs"),
        "root directory index should be blocked by the first failed child in sorted order: {stderr}"
    );
    assert_sorted(&stderr, "bad_a.rs", "bad_b.rs");
    assert_safe_output(&stdout, &stderr, &server.uri());

    let ok_header = read_project_file(project.path(), "ok.rs.h.md");
    assert!(
        ok_header.contains(OK_MARKER),
        "successful sibling leaf header should still be written: {ok_header}"
    );
    assert!(
        !project.path().join("bad_a.rs.h.md").exists(),
        "failed source must not receive a generated header"
    );
    assert!(
        !project.path().join("bad_b.rs.h.md").exists(),
        "failed source must not receive a generated header"
    );
    assert!(
        !project.path().join("index.h.md").exists(),
        "directory output should not be generated after child leaf failures"
    );

    let requests = provider_requests(&server).await;
    assert_eq!(
        requests.len(),
        3,
        "only leaf provider requests should be made when the root directory is blocked"
    );
    assert!(
        requests
            .iter()
            .all(|request| provider_user_message(request).contains("Summarize this source file.")),
        "blocked directory generation must not call the directory provider"
    );
}

#[tokio::test]
async fn failed_leaf_blocks_directory_generation_without_consuming_stale_child_markdown() {
    let server = MockServer::start().await;
    mock_leaf_provider_with_failures(&server, 1).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config_json(&server));
    write_project_file(project.path(), "src/bad_a.rs", "pub fn bad_a() {}\n");
    write_project_file(
        project.path(),
        "src/bad_a.rs.h.md",
        "stale child markdown that must not feed a directory request\n",
    );
    write_project_file(project.path(), "src/index.h.md", "old src index\n");
    write_project_file(project.path(), "index.h.md", "old root index\n");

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

    assert_count_level_stdout(
        &stdout,
        &[
            "1 recognized source/text files discovered",
            "provider summaries requested: 1",
            "provider summaries completed: 0",
            "leaf headers generated: 0",
            "directory provider summaries requested: 0",
            "directory provider summaries completed: 0",
            "directory indexes generated: 0",
            "failures: 3",
        ],
    );
    assert!(
        stderr.contains("phase: directory-child-blocked"),
        "stderr should include directory blocking diagnostics: {stderr}"
    );
    assert!(
        stderr.contains("src/index.h.md"),
        "nested directory index path should be named safely: {stderr}"
    );
    assert!(
        stderr.contains("index.h.md"),
        "root directory index path should be named safely: {stderr}"
    );
    assert_safe_output(&stdout, &stderr, &server.uri());
    assert_eq!(
        read_project_file(project.path(), "src/bad_a.rs.h.md"),
        "stale child markdown that must not feed a directory request\n",
        "failed leaf should preserve the old generated file rather than replacing it"
    );
    assert_eq!(
        read_project_file(project.path(), "src/index.h.md"),
        "old src index\n",
        "blocked directory output should not be replaced"
    );
    assert_eq!(
        read_project_file(project.path(), "index.h.md"),
        "old root index\n",
        "blocked parent directory output should not be replaced"
    );

    let requests = provider_requests(&server).await;
    assert_eq!(requests.len(), 1, "only the leaf provider should be called");
    assert!(
        provider_user_message(&requests[0]).contains("Summarize this source file."),
        "the only provider request should be the failed leaf request"
    );
}

async fn mock_leaf_provider_with_failures(server: &MockServer, expected_calls: u64) {
    let provider_base_url = server.uri();
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(move |request: &wiremock::Request| {
            let user_message = provider_user_message(request);
            if user_message.contains("Path: ok.rs\n\n") {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "choices": [
                        {
                            "message": {
                                "content": format!(
                                    "## Purpose\nGenerated leaf body containing {OK_MARKER}.\n\n## Inputs\nInline fixture source.\n\n## Outputs\nA generated header.\n\n## State mutations\nNone.\n"
                                )
                            }
                        }
                    ]
                }))
            } else {
                ResponseTemplate::new(500).set_body_string(format!(
                    "upstream failed for bearer {FAKE_SECRET} at {provider_base_url}"
                ))
            }
        })
        .expect(expected_calls)
        .mount(server)
        .await;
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

fn provider_user_message(request: &wiremock::Request) -> String {
    let body: Value = request
        .body_json()
        .expect("provider request body should be JSON");
    body["messages"]
        .as_array()
        .expect("provider request should include messages")
        .iter()
        .find(|message| message["role"].as_str() == Some("user"))
        .and_then(|message| message["content"].as_str())
        .expect("provider request should include a user message")
        .to_owned()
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

fn read_project_file(project: &Path, relative_path: &str) -> String {
    fs::read_to_string(project.join(relative_path)).expect("project fixture should be readable")
}

fn provider_config_json(server: &MockServer) -> String {
    format!(
        r#"
        {{
          "provider": {{
            "base_url": "{}/v1",
            "api_key": "{FAKE_SECRET}",
            "model": "{MODEL}",
            "parallelism": 4
          }}
        }}
        "#,
        server.uri()
    )
}

fn default_config_path(home: &Path) -> std::path::PathBuf {
    home.join(".config/kuusi/config.json")
}

fn assert_count_level_stdout(stdout: &str, expected_fragments: &[&str]) {
    for fragment in expected_fragments {
        assert!(
            stdout.contains(fragment),
            "stdout should contain `{fragment}`: {stdout}"
        );
    }
}

fn assert_safe_output(stdout: &str, stderr: &str, provider_base_url: &str) {
    for forbidden in [
        FAKE_SECRET,
        provider_base_url,
        "pub fn ok",
        "pub fn bad_a",
        "pub fn bad_b",
        "stale child markdown that must not feed a directory request",
    ] {
        assert!(
            !stdout.contains(forbidden),
            "stdout must not leak `{forbidden}`: {stdout}"
        );
        assert!(
            !stderr.contains(forbidden),
            "stderr must not leak `{forbidden}`: {stderr}"
        );
    }
    assert!(
        stderr.contains("[REDACTED]"),
        "stderr should show that provider secrets were redacted: {stderr}"
    );
}

fn assert_sorted(haystack: &str, first: &str, second: &str) {
    let first_index = haystack
        .find(first)
        .unwrap_or_else(|| panic!("expected `{first}` in {haystack}"));
    let second_index = haystack
        .find(second)
        .unwrap_or_else(|| panic!("expected `{second}` in {haystack}"));
    assert!(
        first_index < second_index,
        "`{first}` should appear before `{second}` in {haystack}"
    );
}
