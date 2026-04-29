use assert_cmd::Command;
use kuusi::{
    config::ProviderConfig,
    directory_index::{current_directory_index_metadata, render_directory_index},
    discovery::{SourceFile, SourceFileType},
    header::{current_file_header_metadata, render_file_header},
    summarizer::{DEFAULT_DIRECTORY_INDEX_PROMPT, DEFAULT_FILE_SUMMARY_PROMPT},
};
use predicates::prelude::*;
use serde_json::Value;
use std::{
    fs,
    num::NonZeroUsize,
    path::Path,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};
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
async fn nested_source_change_invalidates_nested_directory_ancestors_to_root() {
    let server = MockServer::start().await;
    mock_provider_success(&server, 10).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config_json(&server));
    write_project_file(project.path(), "README.md", "# Project\n");
    write_project_file(project.path(), "src/lib.rs", "pub fn top() {}\n");
    write_project_file(
        project.path(),
        "src/nested/deep.rs",
        "pub fn deep() -> u8 { 1 }\n",
    );

    run_index_success(home.path(), project.path());
    let readme_header_before = read_project_file(project.path(), "README.md.h.md");
    let lib_header_before = read_project_file(project.path(), "src/lib.rs.h.md");
    let deep_header_before = read_project_file(project.path(), "src/nested/deep.rs.h.md");
    let nested_index_before = read_project_file(project.path(), "src/nested/index.h.md");
    let src_index_before = read_project_file(project.path(), "src/index.h.md");
    let root_index_before = read_project_file(project.path(), "index.h.md");

    write_project_file(
        project.path(),
        "src/nested/deep.rs",
        "pub fn deep() -> u8 { 2 }\n",
    );
    let stdout = run_index_success(home.path(), project.path());

    assert_eq!(
        readme_header_before,
        read_project_file(project.path(), "README.md.h.md"),
        "unchanged root source header should be preserved"
    );
    assert_eq!(
        lib_header_before,
        read_project_file(project.path(), "src/lib.rs.h.md"),
        "unchanged sibling source header should be preserved"
    );
    assert_ne!(
        deep_header_before,
        read_project_file(project.path(), "src/nested/deep.rs.h.md"),
        "changed nested source header should be regenerated"
    );
    assert_ne!(
        nested_index_before,
        read_project_file(project.path(), "src/nested/index.h.md"),
        "changed nested child input should invalidate the nested directory index"
    );
    assert_ne!(
        src_index_before,
        read_project_file(project.path(), "src/index.h.md"),
        "changed nested directory index should invalidate the src ancestor index"
    );
    assert_ne!(
        root_index_before,
        read_project_file(project.path(), "index.h.md"),
        "changed src directory index should invalidate the root ancestor index"
    );
    assert!(
        stdout.contains("provider summaries requested: 1"),
        "nested source change should request one leaf summary: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers generated: 1"),
        "nested source change should regenerate one leaf header: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers skipped unchanged: 2"),
        "nested source change should skip two unchanged leaf headers: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries requested: 3"),
        "nested source change should regenerate nested, src, and root indexes: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes generated: 3"),
        "nested source change should generate all ancestor indexes: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes skipped unchanged: 0"),
        "nested source change should leave no current ancestor indexes skipped: {stdout}"
    );
    assert_safe_stdout(&stdout, &[FAKE_SECRET, SUMMARY_BODY, DIRECTORY_BODY]);
    assert_eq!(
        provider_requests(&server).await.len(),
        10,
        "initial run should call three leaves plus three directories; nested change should call one leaf plus three directories"
    );
}

#[tokio::test]
async fn root_level_source_change_skips_unaffected_child_directories() {
    let server = MockServer::start().await;
    mock_provider_success(&server, 8).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config_json(&server));
    write_project_file(project.path(), "README.md", "# Project\n");
    write_project_file(project.path(), "src/lib.rs", "pub fn top() {}\n");
    write_project_file(
        project.path(),
        "src/nested/deep.rs",
        "pub fn deep() -> u8 { 1 }\n",
    );

    run_index_success(home.path(), project.path());
    let readme_header_before = read_project_file(project.path(), "README.md.h.md");
    let lib_header_before = read_project_file(project.path(), "src/lib.rs.h.md");
    let deep_header_before = read_project_file(project.path(), "src/nested/deep.rs.h.md");
    let nested_index_before = read_project_file(project.path(), "src/nested/index.h.md");
    let src_index_before = read_project_file(project.path(), "src/index.h.md");
    let root_index_before = read_project_file(project.path(), "index.h.md");

    write_project_file(
        project.path(),
        "README.md",
        "# Project\n\nUpdated root notes.\n",
    );
    let stdout = run_index_success(home.path(), project.path());

    assert_ne!(
        readme_header_before,
        read_project_file(project.path(), "README.md.h.md"),
        "changed root source header should be regenerated"
    );
    assert_eq!(
        lib_header_before,
        read_project_file(project.path(), "src/lib.rs.h.md"),
        "unchanged child source header should be preserved"
    );
    assert_eq!(
        deep_header_before,
        read_project_file(project.path(), "src/nested/deep.rs.h.md"),
        "unchanged nested source header should be preserved"
    );
    assert_eq!(
        nested_index_before,
        read_project_file(project.path(), "src/nested/index.h.md"),
        "unaffected nested directory index should be skipped and preserved"
    );
    assert_eq!(
        src_index_before,
        read_project_file(project.path(), "src/index.h.md"),
        "unaffected src directory index should be skipped and preserved"
    );
    assert_ne!(
        root_index_before,
        read_project_file(project.path(), "index.h.md"),
        "changed root child input should invalidate only the root directory index"
    );
    assert!(
        stdout.contains("provider summaries requested: 1"),
        "root source change should request one leaf summary: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers skipped unchanged: 2"),
        "root source change should skip two unchanged leaf headers: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries requested: 1"),
        "root source change should request only the root directory summary: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes generated: 1"),
        "root source change should generate only the root directory index: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes skipped unchanged: 2"),
        "root source change should skip unaffected child directory indexes: {stdout}"
    );
    assert_safe_stdout(&stdout, &[FAKE_SECRET, SUMMARY_BODY, DIRECTORY_BODY]);
    assert_eq!(
        provider_requests(&server).await.len(),
        8,
        "initial run should call three leaves plus three directories; root change should call one leaf plus one root directory"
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
    let stale_src_index = render_directory_index(
        &current_directory_index_metadata(
            "src",
            &provider,
            DEFAULT_DIRECTORY_INDEX_PROMPT,
            "stale-child-input-hash".to_owned(),
        ),
        "## Navigation\nExisting stale src navigation that must not feed a parent request.\n",
    );
    let stale_root_index = "old root index that must remain untouched\n";
    write_project_file(project.path(), "src/index.h.md", &stale_src_index);
    write_project_file(project.path(), "index.h.md", stale_root_index);

    let output = run_index_failure(&home, &project);

    assert!(
        output
            .stdout
            .contains("directory provider summaries requested: 1"),
        "stdout should count only the failed child directory provider attempt: {}",
        output.stdout
    );
    assert!(
        output
            .stdout
            .contains("directory provider summaries completed: 0"),
        "stdout should not claim failed directory provider completion: {}",
        output.stdout
    );
    assert!(
        output.stdout.contains("failures: 2"),
        "stdout should count the child provider failure and blocked root: {}",
        output.stdout
    );
    assert!(
        output.stderr.contains("phase: directory-child-blocked"),
        "stderr should group the blocked root failure: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("phase: directory-provider"),
        "stderr should group the child provider failure: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("  - index.h.md: skipped directory index because child directory index generation failed for src/index.h.md"),
        "stderr should explain why the root directory did not consume stale child output: {}",
        output.stderr
    );
    assert!(
        output
            .stderr
            .contains("  - src/index.h.md: provider returned non-success status 500"),
        "stderr should report the provider failure against the child directory output: {}",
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
        stale_src_index,
        "provider failure must not replace the existing stale child directory index"
    );
    assert_eq!(
        read_project_file(project.path(), "index.h.md"),
        stale_root_index,
        "blocked parent directory output should not be replaced"
    );

    let requests = provider_requests(&server).await;
    assert_eq!(
        requests.len(),
        1,
        "root directory provider must not be called"
    );
    let request_message = provider_user_message(&requests[0]);
    assert!(
        request_message.contains("Directory path: src\n\n"),
        "the only directory provider request should target the failed child directory: {request_message}"
    );
    assert!(
        !request_message.contains("Existing stale src navigation"),
        "failed child generation must not consume the existing stale child index: {request_message}"
    );
    assert!(
        !request_message.contains(stale_root_index.trim()),
        "parent stale output must never be sent to the provider: {request_message}"
    );
}

#[tokio::test]
async fn root_directory_provider_failure_preserves_valid_stale_root_index() {
    let server = MockServer::start().await;
    mock_provider_success_then_failure(&server, 3, 4).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config_json(&server));
    write_project_file(project.path(), "README.md", "# Project\n");

    run_index_success(home.path(), project.path());
    let root_index_before = read_project_file(project.path(), "index.h.md");
    write_project_file(
        project.path(),
        "README.md",
        "# Project\n\nChanged root content.\n",
    );

    let output = run_index_failure(&home, &project);

    assert!(
        output.stdout.contains("provider summaries requested: 1"),
        "stdout should report regenerated leaf provider work before directory failure: {}",
        output.stdout
    );
    assert!(
        output.stdout.contains("provider summaries completed: 1"),
        "stdout should report successful leaf provider work before directory failure: {}",
        output.stdout
    );
    assert!(
        output
            .stdout
            .contains("directory provider summaries requested: 1"),
        "stdout should report the attempted root directory provider work: {}",
        output.stdout
    );
    assert!(
        output
            .stdout
            .contains("directory provider summaries completed: 0"),
        "stdout should not claim failed root directory provider completion: {}",
        output.stdout
    );
    assert!(
        output.stdout.contains("failures: 1"),
        "stdout should count the root directory provider failure: {}",
        output.stdout
    );
    assert!(
        output
            .stderr
            .contains("provider returned non-success status 500"),
        "stderr should report the provider failure: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("generate directory index"),
        "stderr should identify the directory generation phase: {}",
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
    assert!(
        !output.stderr.contains(&server.uri()),
        "stderr must not leak raw provider base URLs: {}",
        output.stderr
    );
    assert_eq!(
        read_project_file(project.path(), "index.h.md"),
        root_index_before,
        "provider failure must preserve the valid stale root directory index byte-for-byte"
    );
    assert_eq!(
        provider_requests(&server).await.len(),
        4,
        "initial leaf/root calls plus rerun leaf success and root directory failure should be recorded"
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
        output.stderr.contains("phase: generated-read"),
        "stderr should group the freshness read failure under generated-read: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("phase: directory-child-blocked"),
        "stderr should group the blocked root after freshness read failure: {}",
        output.stderr
    );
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
        output
            .stdout
            .contains("directory provider summaries requested: 0"),
        "stdout should not attempt provider work after freshness-read failure: {}",
        output.stdout
    );
    assert!(
        output.stdout.contains("failures: 2"),
        "stdout should count the directory read failure and blocked root: {}",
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

async fn mock_provider_success_then_failure(
    server: &MockServer,
    successful_calls: usize,
    expected_calls: u64,
) {
    let call_count = Arc::new(AtomicUsize::new(0));

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(move |request: &wiremock::Request| {
            let call_number = call_count.fetch_add(1, Ordering::SeqCst) + 1;
            if call_number > successful_calls {
                return ResponseTemplate::new(500).set_body_string(format!(
                    "directory provider failed for {FAKE_SECRET} at {}",
                    request.url
                ));
            }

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

fn assert_safe_stdout(stdout: &str, forbidden_values: &[&str]) {
    for forbidden in forbidden_values {
        assert!(
            !stdout.contains(forbidden),
            "stdout must stay aggregate/redacted; leaked `{forbidden}` in {stdout}"
        );
    }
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
        max_tokens: NonZeroUsize::new(120_000).expect("max_tokens should be non-zero"),
        reasoning_effort: "medium".to_owned(),
    }
}

fn default_config_path(home: &Path) -> std::path::PathBuf {
    home.join(".config/kuusi/config.json")
}
