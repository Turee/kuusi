use assert_cmd::Command;
use kuusi::{
    config::ProviderConfig,
    directory_index::parse_directory_index,
    discovery::{SourceFile, SourceFileType},
    header::{current_file_header_metadata, parse_file_header, render_file_header},
    summarizer::DEFAULT_FILE_SUMMARY_PROMPT,
};
use predicates::prelude::*;
use serde_json::Value;
use std::{fs, num::NonZeroUsize, path::Path};
use tempfile::tempdir;
use url::Url;
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

const FAKE_SECRET: &str = "sk-test-secret-do-not-print";
const MODEL: &str = "test-model";
const SUMMARY_BODY: &str = "## Purpose\nMock summary.\n\n## Inputs\nThe source file.\n\n## Outputs\nA concise markdown header.\n\n## State mutations\nNone.\n";
const NESTED_DIRECTORY_MARKER: &str = "nested-directory-index-marker";
const SRC_DIRECTORY_MARKER: &str = "src-directory-index-marker";
const ROOT_DIRECTORY_MARKER: &str = "root-directory-index-marker";

fn kuusi() -> Command {
    Command::cargo_bin("kuusi").expect("kuusi binary should build")
}

#[tokio::test]
async fn first_run_generates_leaf_header_with_front_matter_and_body_sections() {
    let server = MockServer::start().await;
    mock_provider_success(&server, 3, SUMMARY_BODY).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    let source = "pub fn answer() -> u8 { 42 }\n";
    write_default_config(home.path(), &provider_config(&server, None));
    write_project_file(project.path(), "src/lib.rs", source);

    let stdout = run_index_success(home.path(), project.path());

    assert!(
        stdout.contains("1 recognized source/text files discovered"),
        "stdout should report discovered source count: {stdout}"
    );
    assert!(
        stdout.contains("provider summaries requested: 1"),
        "stdout should report requested stale summaries: {stdout}"
    );
    assert!(
        stdout.contains("provider summaries completed: 1"),
        "stdout should report completed stale summaries: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers generated: 1"),
        "stdout should report generated leaf headers: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers skipped unchanged: 0"),
        "stdout should report unchanged skips: {stdout}"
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
    assert_safe_stdout(&stdout, &[FAKE_SECRET, source, SUMMARY_BODY, "src/lib.rs"]);

    let rendered = read_project_file(project.path(), "src/lib.rs.h.md");
    let parsed = parse_file_header(&rendered).expect("generated leaf header should parse");
    assert_eq!(parsed.metadata.kind, "file");
    assert_eq!(parsed.metadata.source_path, "src/lib.rs");
    assert_eq!(
        parsed.metadata.source_hash,
        blake3::hash(source.as_bytes()).to_string()
    );
    assert_eq!(parsed.metadata.model, MODEL);
    assert!(!parsed.metadata.prompt_hash.trim().is_empty());
    assert!(!parsed.metadata.provider_identity_hash.trim().is_empty());
    assert!(!parsed.metadata.generated_at.trim().is_empty());
    for section in [
        "## Purpose",
        "## Inputs",
        "## Outputs",
        "## State mutations",
    ] {
        assert!(
            parsed.body.contains(section),
            "generated body should include required section {section}: {}",
            parsed.body
        );
    }
    let front_matter = front_matter(&rendered);
    assert!(!front_matter.contains(FAKE_SECRET));
    assert!(!front_matter.contains(&server.uri()));

    let src_index = parse_directory_index(&read_project_file(project.path(), "src/index.h.md"))
        .expect("src directory index should parse");
    assert_eq!(src_index.metadata.kind, "directory");
    assert_eq!(src_index.metadata.directory_path, "src");
    assert!(!src_index.metadata.child_input_hash.trim().is_empty());

    let root_index = parse_directory_index(&read_project_file(project.path(), "index.h.md"))
        .expect("root directory index should parse");
    assert_eq!(root_index.metadata.kind, "directory");
    assert_eq!(root_index.metadata.directory_path, ".");
    assert!(!root_index.metadata.child_input_hash.trim().is_empty());
}

#[tokio::test]
async fn nested_sources_generate_child_directory_indexes_before_root() {
    let server = MockServer::start().await;
    mock_provider_success_with_directory_markers(&server, 6).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config(&server, None));
    write_project_file(project.path(), "README.md", "# Project\n");
    write_project_file(project.path(), "src/lib.rs", "pub mod nested;\n");
    write_project_file(project.path(), "src/nested/deep.rs", "pub fn deep() {}\n");

    let stdout = run_index_success(home.path(), project.path());

    assert!(
        stdout.contains("directory provider summaries requested: 3"),
        "stdout should report requested directory summaries: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries completed: 3"),
        "stdout should report completed directory summaries: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes generated: 3"),
        "stdout should report generated directory indexes: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes skipped unchanged: 0"),
        "stdout should report skipped directory indexes: {stdout}"
    );

    for (relative_path, directory_path, expected_marker) in [
        (
            "src/nested/index.h.md",
            "src/nested",
            NESTED_DIRECTORY_MARKER,
        ),
        ("src/index.h.md", "src", SRC_DIRECTORY_MARKER),
        ("index.h.md", ".", ROOT_DIRECTORY_MARKER),
    ] {
        let rendered = read_project_file(project.path(), relative_path);
        let parsed = parse_directory_index(&rendered).expect("directory index should parse");
        assert_eq!(parsed.metadata.kind, "directory");
        assert_eq!(parsed.metadata.directory_path, directory_path);
        assert!(!parsed.metadata.child_input_hash.trim().is_empty());
        assert!(
            parsed.body.contains(expected_marker),
            "provider body should be preserved for {relative_path}: {}",
            parsed.body
        );
        let front_matter = front_matter(&rendered);
        assert!(!front_matter.contains(FAKE_SECRET));
        assert!(!front_matter.contains(&server.uri()));
    }

    let requests = provider_requests(&server).await;
    let directory_request_messages = requests
        .iter()
        .map(provider_user_message)
        .filter(|message| message.contains("Generate a directory navigation guide."))
        .collect::<Vec<_>>();
    assert_eq!(
        directory_request_messages.len(),
        3,
        "three directory provider requests should be made"
    );
    let nested_request = directory_request_message_for(&directory_request_messages, "src/nested");
    assert!(nested_request.contains("Child: src/nested/deep.rs.h.md"));
    assert!(nested_request.contains("Mock summary"));

    let src_request = directory_request_message_for(&directory_request_messages, "src");
    assert!(src_request.contains("Child: src/lib.rs.h.md"));
    assert!(src_request.contains("Child: src/nested/index.h.md"));
    assert!(
        src_request.contains(NESTED_DIRECTORY_MARKER),
        "src directory request should include the nested directory index body: {src_request}"
    );

    let root_request = directory_request_message_for(&directory_request_messages, ".");
    assert!(root_request.contains("Child: README.md.h.md"));
    assert!(root_request.contains("Child: src/index.h.md"));
    assert!(
        root_request.contains(SRC_DIRECTORY_MARKER),
        "root request should include the generated src directory index body, proving root-last input dependency: {root_request}"
    );
}

#[tokio::test]
async fn unchanged_rerun_skips_leaf_header_without_contacting_provider_for_leaf_summary() {
    let server = MockServer::start().await;
    mock_provider_success(&server, 3, SUMMARY_BODY).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config(&server, None));
    write_project_file(
        project.path(),
        "src/lib.rs",
        "pub fn answer() -> u8 { 42 }\n",
    );

    run_index_success(home.path(), project.path());
    let before = read_project_file(project.path(), "src/lib.rs.h.md");
    let src_index_before = read_project_file(project.path(), "src/index.h.md");
    let root_index_before = read_project_file(project.path(), "index.h.md");

    let stdout = run_index_success(home.path(), project.path());
    let after = read_project_file(project.path(), "src/lib.rs.h.md");
    let src_index_after = read_project_file(project.path(), "src/index.h.md");
    let root_index_after = read_project_file(project.path(), "index.h.md");

    assert_eq!(
        before, after,
        "unchanged rerun should not rewrite the header"
    );
    assert_eq!(
        src_index_before, src_index_after,
        "unchanged rerun should not rewrite the src directory index"
    );
    assert_eq!(
        root_index_before, root_index_after,
        "unchanged rerun should not rewrite the root directory index"
    );
    assert!(
        stdout.contains("provider summaries requested: 0"),
        "unchanged rerun should request no summaries: {stdout}"
    );
    assert!(
        stdout.contains("provider summaries completed: 0"),
        "unchanged rerun should complete no summaries: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers generated: 0"),
        "unchanged rerun should generate no headers: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers skipped unchanged: 1"),
        "unchanged rerun should report one skipped header: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries requested: 0"),
        "directory indexes should not request provider summaries on unchanged rerun: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries completed: 0"),
        "directory indexes should complete no provider summaries on unchanged rerun: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes generated: 0"),
        "directory indexes should be skipped on unchanged rerun: {stdout}"
    );
    assert!(
        stdout.contains("directory indexes skipped unchanged: 2"),
        "directory indexes should report two skipped unchanged indexes: {stdout}"
    );
    assert_eq!(
        provider_requests(&server).await.len(),
        3,
        "first run should call once for leaf plus two directories; second run should call provider zero times"
    );
}

#[tokio::test]
async fn modifying_one_source_regenerates_only_that_leaf_header() {
    let server = MockServer::start().await;
    mock_provider_success(&server, 7, SUMMARY_BODY).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config(&server, None));
    write_project_file(project.path(), "src/a.rs", "pub fn a() -> u8 { 1 }\n");
    write_project_file(project.path(), "src/b.rs", "pub fn b() -> u8 { 2 }\n");

    run_index_success(home.path(), project.path());
    let a_before = read_project_file(project.path(), "src/a.rs.h.md");
    let b_before = read_project_file(project.path(), "src/b.rs.h.md");

    write_project_file(project.path(), "src/b.rs", "pub fn b() -> u8 { 3 }\n");
    let stdout = run_index_success(home.path(), project.path());
    let a_after = read_project_file(project.path(), "src/a.rs.h.md");
    let b_after = read_project_file(project.path(), "src/b.rs.h.md");

    assert_eq!(
        a_before, a_after,
        "unchanged source header should be preserved"
    );
    assert_ne!(
        b_before, b_after,
        "changed source header should be regenerated"
    );
    assert!(
        stdout.contains("provider summaries requested: 1"),
        "changed-file rerun should request one summary: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers generated: 1"),
        "changed-file rerun should generate one header: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers skipped unchanged: 1"),
        "changed-file rerun should skip one unchanged header: {stdout}"
    );
    assert_eq!(
        provider_requests(&server).await.len(),
        7,
        "first run should call twice for leaves plus two directories; changed-file rerun should call once for leaf plus two directories"
    );
}

#[tokio::test]
async fn provider_secret_is_redacted_from_generated_markdown_body() {
    let server = MockServer::start().await;
    mock_provider_success(
        &server,
        3,
        &format!(
            "## Purpose\nProvider mentioned {FAKE_SECRET}.\n\n## Inputs\nNone.\n\n## Outputs\nNone.\n\n## State mutations\nNone.\n"
        ),
    )
    .await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config(&server, None));
    write_project_file(
        project.path(),
        "src/lib.rs",
        "pub fn answer() -> u8 { 42 }\n",
    );

    let stdout = run_index_success(home.path(), project.path());
    let rendered = read_project_file(project.path(), "src/lib.rs.h.md");

    assert!(!stdout.contains(FAKE_SECRET));
    assert!(
        rendered.contains("[REDACTED]"),
        "generated markdown should contain redaction marker: {rendered}"
    );
    assert!(
        !rendered.contains(FAKE_SECRET),
        "generated markdown must not leak provider API key: {rendered}"
    );
    let root_index = read_project_file(project.path(), "index.h.md");
    assert!(
        root_index.contains("[REDACTED]"),
        "directory markdown should contain redaction marker: {root_index}"
    );
    assert!(
        !root_index.contains(FAKE_SECRET),
        "directory markdown must not leak provider API key: {root_index}"
    );
}

#[tokio::test]
async fn malformed_existing_leaf_header_is_stale_and_replaced_after_provider_success() {
    let server = MockServer::start().await;
    mock_provider_success(&server, 3, SUMMARY_BODY).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config(&server, None));
    write_project_file(
        project.path(),
        "src/lib.rs",
        "pub fn answer() -> u8 { 42 }\n",
    );
    write_project_file(
        project.path(),
        "src/lib.rs.h.md",
        "---\n: not yaml\n---\nold body\n",
    );

    let stdout = run_index_success(home.path(), project.path());
    let rendered = read_project_file(project.path(), "src/lib.rs.h.md");

    assert!(
        stdout.contains("provider summaries requested: 1"),
        "malformed header should be treated as stale: {stdout}"
    );
    assert!(
        stdout.contains("leaf headers generated: 1"),
        "malformed header should be replaced: {stdout}"
    );
    let parsed = parse_file_header(&rendered).expect("replacement header should parse");
    assert_eq!(parsed.metadata.source_path, "src/lib.rs");
    assert!(parsed.body.contains("Mock summary"));
}

#[tokio::test]
async fn provider_failure_preserves_current_headers_and_writes_no_new_headers() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(500)
                .set_body_string(format!("provider failed for bearer {FAKE_SECRET}")),
        )
        .expect(2)
        .mount(&server)
        .await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config(&server, None));
    let lib_source = "pub fn answer() -> u8 { 42 }\n";
    write_project_file(project.path(), "src/lib.rs", lib_source);
    write_project_file(project.path(), "README.md", "# Project\n");
    let current_header = current_header_for(project.path(), &server, "src/lib.rs", lib_source);
    write_project_file(project.path(), "src/lib.rs.h.md", &current_header);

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
        stdout.contains("leaf headers skipped unchanged: 1"),
        "stdout should report the preserved current header: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries requested: 1"),
        "stdout should report independent directory provider work attempted before failure: {stdout}"
    );
    assert!(
        stdout.contains("directory provider summaries completed: 0"),
        "stdout should not claim failed directory provider work completed: {stdout}"
    );
    assert!(
        stdout.contains("failures: 3"),
        "stdout should report leaf, directory provider, and blocked root failures: {stdout}"
    );
    assert!(
        stderr.contains("provider returned non-success status 500"),
        "stderr should report provider status failure: {stderr}"
    );
    assert!(
        stderr.contains("[REDACTED]"),
        "stderr should redact provider failure body: {stderr}"
    );
    assert!(
        !stderr.contains(FAKE_SECRET),
        "stderr must not leak API key: {stderr}"
    );
    assert_eq!(
        read_project_file(project.path(), "src/lib.rs.h.md"),
        current_header,
        "current header should remain unchanged when provider batch fails"
    );
    assert!(
        !project.path().join("README.md.h.md").exists(),
        "missing stale header should not be written when provider batch fails"
    );
}

async fn mock_provider_success(server: &MockServer, expected_calls: u64, body: &str) {
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "choices": [
                {
                    "message": {
                        "content": body
                    }
                }
            ]
        })))
        .expect(expected_calls)
        .mount(server)
        .await;
}

async fn mock_provider_success_with_directory_markers(server: &MockServer, expected_calls: u64) {
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(|request: &wiremock::Request| {
            let user_message = provider_user_message(request);
            let content = if user_message.contains("Summarize this source file.") {
                SUMMARY_BODY
            } else if user_message.contains("Directory path: src/nested\n\n") {
                "## Navigation\nNested navigation body includes nested-directory-index-marker.\n"
            } else if user_message.contains("Directory path: src\n\n") {
                "## Navigation\nSrc navigation body includes src-directory-index-marker.\n"
            } else if user_message.contains("Directory path: .\n\n") {
                "## Navigation\nRoot navigation body includes root-directory-index-marker.\n"
            } else {
                "## Navigation\nUnexpected request shape.\n"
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

fn directory_request_message_for<'a>(messages: &'a [String], directory_path: &str) -> &'a str {
    let needle = format!("Directory path: {directory_path}\n\n");
    let matches = messages
        .iter()
        .filter(|message| message.contains(&needle))
        .collect::<Vec<_>>();
    assert_eq!(
        matches.len(),
        1,
        "expected exactly one directory request for `{directory_path}`; messages: {messages:?}"
    );
    matches[0]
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

fn assert_safe_stdout(stdout: &str, forbidden: &[&str]) {
    for value in forbidden {
        assert!(
            !stdout.contains(value),
            "stdout must stay aggregate-only and safe; leaked `{value}` in {stdout}"
        );
    }
}

fn current_header_for(
    project: &Path,
    server: &MockServer,
    relative_path: &str,
    contents: &str,
) -> String {
    let source = SourceFile {
        absolute_path: project.join(relative_path),
        relative_path: relative_path.into(),
        file_type: if relative_path.ends_with(".md") {
            SourceFileType::Text
        } else {
            SourceFileType::Source
        },
        byte_len: contents.len() as u64,
        blake3: blake3::hash(contents.as_bytes()).to_string(),
    };
    let provider = ProviderConfig {
        base_url: Url::parse(&format!("{}/v1", server.uri())).expect("provider URL should parse"),
        api_key: FAKE_SECRET.to_owned(),
        model: MODEL.to_owned(),
        parallelism: NonZeroUsize::new(4).expect("parallelism should be non-zero"),
        max_tokens: NonZeroUsize::new(120_000).expect("max_tokens should be non-zero"),
        reasoning_effort: "medium".to_owned(),
    };
    let metadata = current_file_header_metadata(&source, &provider, DEFAULT_FILE_SUMMARY_PROMPT);

    render_file_header(&metadata, SUMMARY_BODY)
}

fn front_matter(rendered: &str) -> &str {
    let rest = rendered
        .strip_prefix("---\n")
        .expect("rendered header should start with front matter");
    let end = rest
        .find("\n---\n")
        .expect("rendered header should close front matter");
    &rest[..end]
}
