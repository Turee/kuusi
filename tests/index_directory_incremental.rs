use assert_cmd::Command;
use kuusi::{
    config::ProviderConfig,
    directory_index::{current_directory_index_metadata, render_directory_index},
    discovery::{SourceFile, SourceFileType},
    header::{current_file_header_metadata, render_file_header},
    summarizer::{DEFAULT_DIRECTORY_INDEX_PROMPT, DEFAULT_FILE_SUMMARY_PROMPT},
};
use predicates::prelude::*;
use std::{fs, num::NonZeroUsize, path::Path};
use tempfile::{tempdir, TempDir};
use url::Url;
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

const FAKE_SECRET: &str = "sk-test-secret-do-not-print";
const MODEL: &str = "test-model";
const SUMMARY_BODY: &str = "## Purpose\nMock summary.\n";
const DIRECTORY_BODY: &str = "## Navigation\nMock directory navigation.\n";

fn kuusi() -> Command {
    Command::cargo_bin("kuusi").expect("kuusi binary should build")
}

#[tokio::test]
async fn unchanged_rerun_skips_current_directory_indexes_without_provider_calls() {
    let server = MockServer::start().await;
    mock_provider_success(&server, 3).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config_json(&server));
    write_project_file(
        project.path(),
        "src/lib.rs",
        "pub fn answer() -> u8 { 42 }\n",
    );

    run_index_success(home.path(), project.path());
    let leaf_before = read_project_file(project.path(), "src/lib.rs.h.md");
    let src_index_before = read_project_file(project.path(), "src/index.h.md");
    let root_index_before = read_project_file(project.path(), "index.h.md");

    let stdout = run_index_success(home.path(), project.path());

    assert_eq!(
        leaf_before,
        read_project_file(project.path(), "src/lib.rs.h.md"),
        "unchanged rerun should preserve leaf header bytes"
    );
    assert_eq!(
        src_index_before,
        read_project_file(project.path(), "src/index.h.md"),
        "unchanged rerun should preserve src directory index bytes"
    );
    assert_eq!(
        root_index_before,
        read_project_file(project.path(), "index.h.md"),
        "unchanged rerun should preserve root directory index bytes"
    );
    assert!(
        stdout.contains("provider summaries requested: 0"),
        "unchanged rerun should skip leaf provider calls: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries requested: 0"),
        "unchanged rerun should skip directory provider calls: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes generated: 0"),
        "unchanged rerun should generate no directory indexes: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes skipped unchanged: 2"),
        "unchanged rerun should report skipped src and root indexes: {stdout}"
    );
    assert_eq!(
        provider_requests(&server).await.len(),
        3,
        "only the initial leaf/src/root provider calls should be recorded"
    );
}

#[tokio::test]
async fn malformed_existing_directory_index_is_stale_and_replaced() {
    let server = MockServer::start().await;
    mock_provider_success(&server, 3).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config_json(&server));
    write_project_file(project.path(), "README.md", "# Project\n");

    run_index_success(home.path(), project.path());
    write_project_file(
        project.path(),
        "index.h.md",
        "---\n: not yaml\n---\nstale body\n",
    );

    let stdout = run_index_success(home.path(), project.path());
    let replacement = read_project_file(project.path(), "index.h.md");

    assert!(
        stdout.contains("provider summaries requested: 0"),
        "leaf header should remain current while malformed directory index is stale: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries requested: 1"),
        "malformed directory index should trigger regeneration for that directory: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes generated: 1"),
        "malformed directory index should be replaced after provider success: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes skipped unchanged: 0"),
        "single malformed root directory index should leave no current directory indexes to skip: {stdout}"
    );
    assert!(
        replacement.contains("kind: directory"),
        "replacement should contain parseable directory metadata: {replacement}"
    );
    assert!(
        replacement.contains(DIRECTORY_BODY.trim()),
        "replacement should contain provider directory body: {replacement}"
    );
}

#[tokio::test]
async fn directory_provider_failure_preserves_existing_stale_index() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(500)
                .set_body_string(format!("directory provider failed for {FAKE_SECRET}")),
        )
        .expect(1)
        .mount(&server)
        .await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    let source = "pub fn answer() -> u8 { 42 }\n";
    let provider = provider_config(&server);
    write_default_config(home.path(), &provider_config_json(&server));
    write_project_file(project.path(), "src/lib.rs", source);
    write_project_file(
        project.path(),
        "src/lib.rs.h.md",
        &current_header_for(project.path(), &provider, "src/lib.rs", source),
    );
    let stale_index = render_directory_index(
        &current_directory_index_metadata(
            "src",
            &provider,
            DEFAULT_DIRECTORY_INDEX_PROMPT,
            "stale-child-input-hash".to_owned(),
        ),
        "## Navigation\nExisting stale navigation.\n",
    );
    write_project_file(project.path(), "src/index.h.md", &stale_index);

    let output = run_index_failure(&home, &project);

    assert!(
        output
            .stderr
            .contains("provider returned non-success status 500"),
        "stderr should report the provider failure: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("[REDACTED]"),
        "stderr should redact provider body secrets: {}",
        output.stderr
    );
    assert!(
        !output.stderr.contains(FAKE_SECRET),
        "stderr must not leak provider secrets: {}",
        output.stderr
    );
    assert_eq!(
        read_project_file(project.path(), "src/index.h.md"),
        stale_index,
        "provider failure must not replace the existing stale directory index"
    );
}

#[test]
fn unreadable_existing_directory_index_fails_freshness_check_explicitly() {
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    let server_url = "https://llm.example.test/v1";
    let source = "pub fn answer() -> u8 { 42 }\n";
    let provider = provider_config_for_url(server_url);
    write_default_config(home.path(), &provider_config_json_for_url(server_url));
    write_project_file(project.path(), "src/lib.rs", source);
    write_project_file(
        project.path(),
        "src/lib.rs.h.md",
        &current_header_for(project.path(), &provider, "src/lib.rs", source),
    );
    fs::create_dir_all(project.path().join("src/index.h.md"))
        .expect("directory-shaped index fixture should be created");

    let output = run_index_failure(&home, &project);

    assert!(
        output
            .stderr
            .contains("read existing directory index for freshness check"),
        "stderr should identify the freshness read phase: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("src/index.h.md"),
        "stderr should include the safe target path: {}",
        output.stderr
    );
    assert!(
        output.stdout.is_empty(),
        "stdout should stay empty on failure: {}",
        output.stdout
    );
}

struct CommandOutput {
    stdout: String,
    stderr: String,
}

fn run_index_success(home: &Path, project: &Path) -> String {
    let output = kuusi()
        .arg("index")
        .env("HOME", home)
        .current_dir(project)
        .assert()
        .success()
        .stderr(predicate::str::is_empty())
        .get_output()
        .stdout
        .clone();

    String::from_utf8(output).expect("stdout should be UTF-8")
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

async fn mock_provider_success(server: &MockServer, expected_calls: u64) {
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(|request: &wiremock::Request| {
            let body = String::from_utf8(request.body.clone())
                .expect("provider request body should be UTF-8");
            let content = if body.contains("Generate a directory navigation guide.") {
                DIRECTORY_BODY
            } else {
                SUMMARY_BODY
            };
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [
                    {
                        "message": {
                            "content": content
                        }
                    }
                ]
            }))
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

fn current_header_for(
    project: &Path,
    provider: &ProviderConfig,
    relative_path: &str,
    contents: &str,
) -> String {
    let source = SourceFile {
        absolute_path: project.join(relative_path),
        relative_path: relative_path.into(),
        file_type: SourceFileType::Source,
        byte_len: contents.len() as u64,
        blake3: blake3::hash(contents.as_bytes()).to_string(),
    };
    let metadata = current_file_header_metadata(&source, provider, DEFAULT_FILE_SUMMARY_PROMPT);

    render_file_header(&metadata, SUMMARY_BODY)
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
    provider_config_json_for_url(&format!("{}/v1", server.uri()))
}

fn provider_config_json_for_url(base_url: &str) -> String {
    format!(
        r#"
        {{
          "provider": {{
            "base_url": "{base_url}",
            "api_key": "{FAKE_SECRET}",
            "model": "{MODEL}"
          }}
        }}
        "#
    )
}

fn provider_config(server: &MockServer) -> ProviderConfig {
    provider_config_for_url(&format!("{}/v1", server.uri()))
}

fn provider_config_for_url(base_url: &str) -> ProviderConfig {
    ProviderConfig {
        base_url: Url::parse(base_url).expect("provider URL should parse"),
        api_key: FAKE_SECRET.to_owned(),
        model: MODEL.to_owned(),
        parallelism: NonZeroUsize::new(4).expect("parallelism should be non-zero"),
    }
}

fn default_config_path(home: &Path) -> std::path::PathBuf {
    home.join(".config/kuusi/config.json")
}
