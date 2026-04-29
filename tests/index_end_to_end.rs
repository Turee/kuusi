use assert_cmd::Command;
use kuusi::{directory_index::parse_directory_index, header::parse_file_header};
use predicates::prelude::*;
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};
use tempfile::tempdir;
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

const FAKE_SECRET: &str = "sk-test-secret-do-not-print";
const MODEL: &str = "test-model";
const README_SOURCE: &str = "# Fixture project\n\nThis README should be summarized.\n";
const LIB_SOURCE: &str = "pub mod nested;\n\npub fn top() -> &'static str { \"top\" }\n";
const DEEP_SOURCE: &str = "pub fn deep() -> usize { 42 }\n";
const IGNORED_SOURCE: &str = "pub fn ignored_secret() -> &'static str { \"ignored\" }\n";
const README_LEAF_MARKER: &str = "leaf-summary-marker:README.md";
const LIB_LEAF_MARKER: &str = "leaf-summary-marker:src/lib.rs";
const DEEP_LEAF_MARKER: &str = "leaf-summary-marker:src/nested/deep.rs";
const NESTED_DIRECTORY_MARKER: &str = "directory-marker:src/nested";
const SRC_DIRECTORY_MARKER: &str = "directory-marker:src";
const ROOT_DIRECTORY_MARKER: &str = "directory-marker:root";

fn kuusi() -> Command {
    Command::cargo_bin("kuusi").expect("kuusi binary should build")
}

#[tokio::test]
async fn nested_fixture_generates_full_index_tree_and_unchanged_rerun_skips_all_provider_work() {
    let server = MockServer::start().await;
    mock_marker_provider(&server, 6).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(home.path(), &provider_config_json(&server));
    write_project_file(project.path(), ".gitignore", "ignored/\n*.secret.md\n");
    write_project_file(project.path(), "README.md", README_SOURCE);
    write_project_file(project.path(), "src/lib.rs", LIB_SOURCE);
    write_project_file(project.path(), "src/nested/deep.rs", DEEP_SOURCE);
    write_project_file(project.path(), "ignored/ghost.rs", IGNORED_SOURCE);
    write_project_file(project.path(), "notes.secret.md", "ignored secret notes\n");
    write_project_file(
        project.path(),
        "README.md.h.md",
        "preexisting generated noise\n",
    );
    write_project_file(
        project.path(),
        "src/nested/index.h.md",
        "preexisting nested index noise\n",
    );
    write_project_file(
        project.path(),
        "index.h.md",
        "preexisting root index noise\n",
    );

    let first_stdout = run_index_success(home.path(), project.path());

    assert_count_level_stdout(
        &first_stdout,
        &[
            "3 recognized source/text files discovered",
            "provider summaries requested: 3",
            "provider summaries completed: 3",
            "leaf headers generated: 3",
            "leaf headers skipped unchanged: 0",
            "directory provider summaries requested: 3",
            "directory provider summaries completed: 3",
            "directory indexes generated: 3",
            "directory indexes skipped unchanged: 0",
            "failures: 0",
        ],
    );
    assert_safe_output(
        &first_stdout,
        &[
            FAKE_SECRET,
            &server.uri(),
            README_SOURCE,
            LIB_SOURCE,
            DEEP_SOURCE,
            IGNORED_SOURCE,
            "README.md",
            "src/lib.rs",
            "src/nested/deep.rs",
        ],
    );

    assert_eq!(
        generated_markdown_files(project.path()),
        vec![
            "README.md.h.md",
            "index.h.md",
            "src/index.h.md",
            "src/lib.rs.h.md",
            "src/nested/deep.rs.h.md",
            "src/nested/index.h.md",
        ],
        "the run should produce exactly the expected leaf headers and directory indexes"
    );
    assert!(
        !project.path().join("ignored/ghost.rs.h.md").exists(),
        "ignored sources must not produce generated headers"
    );
    assert!(
        !project.path().join("notes.secret.md.h.md").exists(),
        "gitignored text files must not produce generated headers"
    );

    assert_leaf_header(
        project.path(),
        "README.md.h.md",
        "README.md",
        README_LEAF_MARKER,
    );
    assert_leaf_header(
        project.path(),
        "src/lib.rs.h.md",
        "src/lib.rs",
        LIB_LEAF_MARKER,
    );
    assert_leaf_header(
        project.path(),
        "src/nested/deep.rs.h.md",
        "src/nested/deep.rs",
        DEEP_LEAF_MARKER,
    );
    assert_directory_index(
        project.path(),
        "src/nested/index.h.md",
        "src/nested",
        &[NESTED_DIRECTORY_MARKER, DEEP_LEAF_MARKER],
    );
    assert_directory_index(
        project.path(),
        "src/index.h.md",
        "src",
        &[
            SRC_DIRECTORY_MARKER,
            LIB_LEAF_MARKER,
            NESTED_DIRECTORY_MARKER,
        ],
    );
    assert_directory_index(
        project.path(),
        "index.h.md",
        ".",
        &[
            ROOT_DIRECTORY_MARKER,
            README_LEAF_MARKER,
            SRC_DIRECTORY_MARKER,
        ],
    );
    assert_generated_files_are_redacted(project.path(), &server.uri());

    let requests = provider_requests(&server).await;
    assert_eq!(
        requests.len(),
        6,
        "first run should contact the provider for three leaves and three directory indexes"
    );
    assert_directory_requests_include_child_markers(&requests);

    let generated_before = generated_file_bytes(project.path());
    let second_stdout = run_index_success(home.path(), project.path());
    let generated_after = generated_file_bytes(project.path());

    assert_eq!(
        generated_before, generated_after,
        "unchanged rerun should preserve every generated file byte-for-byte"
    );
    assert_eq!(
        provider_requests(&server).await.len(),
        6,
        "unchanged rerun should not contact the provider"
    );
    assert_count_level_stdout(
        &second_stdout,
        &[
            "3 recognized source/text files discovered",
            "provider summaries requested: 0",
            "provider summaries completed: 0",
            "leaf headers generated: 0",
            "leaf headers skipped unchanged: 3",
            "directory provider summaries requested: 0",
            "directory provider summaries completed: 0",
            "directory indexes generated: 0",
            "directory indexes skipped unchanged: 3",
            "failures: 0",
        ],
    );
    assert_safe_output(
        &second_stdout,
        &[
            FAKE_SECRET,
            &server.uri(),
            README_SOURCE,
            LIB_SOURCE,
            DEEP_SOURCE,
            IGNORED_SOURCE,
            "README.md",
            "src/lib.rs",
            "src/nested/deep.rs",
        ],
    );
}

#[tokio::test]
async fn files_over_configured_max_tokens_are_skipped_without_blocking_directory_indexes() {
    let server = MockServer::start().await;
    mock_generic_provider(&server, 2).await;
    let home = tempdir().expect("temp HOME should be created");
    let project = tempdir().expect("temp project should be created");
    write_default_config(
        home.path(),
        &provider_config_json_with_max_tokens(&server, 64),
    );
    write_project_file(
        project.path(),
        "small.rs",
        "pub fn small() -> usize { 1 }\n",
    );
    write_project_file(
        project.path(),
        "large.rs",
        &"pub fn large() {}\n".repeat(16),
    );

    let stdout = run_index_success(home.path(), project.path());

    assert_count_level_stdout(
        &stdout,
        &[
            "2 recognized source/text files discovered",
            "provider summaries requested: 1",
            "provider summaries completed: 1",
            "leaf headers generated: 1",
            "leaf headers skipped unchanged: 0",
            "leaf headers skipped too large: 1",
            "directory provider summaries requested: 1",
            "directory provider summaries completed: 1",
            "directory indexes generated: 1",
            "failures: 0",
        ],
    );
    assert!(
        project.path().join("small.rs.h.md").exists(),
        "small source should still be summarized"
    );
    assert!(
        !project.path().join("large.rs.h.md").exists(),
        "oversized source should not produce a leaf header"
    );
    assert_directory_index(
        project.path(),
        "index.h.md",
        ".",
        &[
            "directory-marker:generic-root",
            "leaf-summary-marker:generic",
        ],
    );

    let requests = provider_requests(&server).await;
    assert_eq!(
        requests.len(),
        2,
        "only the small leaf and root directory should contact the provider"
    );
    for request in requests {
        let message = provider_user_message(&request);
        assert!(
            !message.contains("Path: large.rs"),
            "oversized file must not be sent to the provider: {message}"
        );
        assert!(
            !message.contains("pub fn large"),
            "oversized file body must not be sent to the provider: {message}"
        );
    }
}

async fn mock_marker_provider(server: &MockServer, expected_calls: u64) {
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(|request: &wiremock::Request| {
            let user_message = provider_user_message(request);
            let content = if user_message.contains("Summarize this source file.") {
                if user_message.contains("Path: README.md\n\n") {
                    leaf_body(README_LEAF_MARKER)
                } else if user_message.contains("Path: src/lib.rs\n\n") {
                    leaf_body(LIB_LEAF_MARKER)
                } else if user_message.contains("Path: src/nested/deep.rs\n\n") {
                    leaf_body(DEEP_LEAF_MARKER)
                } else {
                    leaf_body("leaf-summary-marker:unexpected")
                }
            } else if user_message.contains("Directory path: src/nested\n\n") {
                directory_body(NESTED_DIRECTORY_MARKER, &[DEEP_LEAF_MARKER])
            } else if user_message.contains("Directory path: src\n\n") {
                directory_body(
                    SRC_DIRECTORY_MARKER,
                    &[LIB_LEAF_MARKER, NESTED_DIRECTORY_MARKER],
                )
            } else if user_message.contains("Directory path: .\n\n") {
                directory_body(
                    ROOT_DIRECTORY_MARKER,
                    &[README_LEAF_MARKER, SRC_DIRECTORY_MARKER],
                )
            } else {
                directory_body("directory-marker:unexpected", &["missing-child-marker"])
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

async fn mock_generic_provider(server: &MockServer, expected_calls: u64) {
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(|request: &wiremock::Request| {
            let user_message = provider_user_message(request);
            let content = if user_message.contains("Summarize this source file.") {
                leaf_body("leaf-summary-marker:generic")
            } else {
                directory_body(
                    "directory-marker:generic-root",
                    &["leaf-summary-marker:generic"],
                )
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

fn leaf_body(marker: &str) -> String {
    format!(
        "## Purpose\nGenerated leaf body containing {marker}.\n\n## Inputs\nInline fixture source.\n\n## Outputs\nA generated header.\n\n## State mutations\nNone.\n"
    )
}

fn directory_body(marker: &str, child_markers: &[&str]) -> String {
    format!(
        "## Navigation\nGenerated directory navigation containing {marker} and child markers {}.\n",
        child_markers.join(", ")
    )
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

async fn provider_requests(server: &MockServer) -> Vec<wiremock::Request> {
    server
        .received_requests()
        .await
        .expect("mock server should record provider requests")
        .into_iter()
        .filter(|request| request.url.path() == "/v1/chat/completions")
        .collect()
}

fn assert_directory_requests_include_child_markers(requests: &[wiremock::Request]) {
    let directory_messages = requests
        .iter()
        .map(provider_user_message)
        .filter(|message| message.contains("Generate a directory navigation guide."))
        .collect::<Vec<_>>();
    assert_eq!(
        directory_messages.len(),
        3,
        "three directory requests should be recorded"
    );

    let nested = directory_request_message_for(&directory_messages, "src/nested");
    assert!(nested.contains("Child: src/nested/deep.rs.h.md"));
    assert!(nested.contains(DEEP_LEAF_MARKER));

    let src = directory_request_message_for(&directory_messages, "src");
    assert!(src.contains("Child: src/lib.rs.h.md"));
    assert!(src.contains("Child: src/nested/index.h.md"));
    assert!(src.contains(NESTED_DIRECTORY_MARKER));

    let root = directory_request_message_for(&directory_messages, ".");
    assert!(root.contains("Child: README.md.h.md"));
    assert!(root.contains("Child: src/index.h.md"));
    assert!(root.contains(SRC_DIRECTORY_MARKER));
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

fn assert_leaf_header(project: &Path, relative_path: &str, source_path: &str, marker: &str) {
    let rendered = read_project_file(project, relative_path);
    let parsed = parse_file_header(&rendered)
        .unwrap_or_else(|| panic!("generated leaf header should parse: {relative_path}"));
    assert_eq!(
        parsed.metadata.kind, "file",
        "wrong metadata kind for {relative_path}"
    );
    assert_eq!(
        parsed.metadata.source_path, source_path,
        "wrong source path for {relative_path}"
    );
    assert_eq!(
        parsed.metadata.model, MODEL,
        "wrong model for {relative_path}"
    );
    assert!(
        !parsed.metadata.source_hash.trim().is_empty(),
        "missing source hash for {relative_path}"
    );
    assert!(
        !parsed.metadata.prompt_hash.trim().is_empty(),
        "missing prompt hash for {relative_path}"
    );
    assert!(
        !parsed.metadata.provider_identity_hash.trim().is_empty(),
        "missing provider identity hash for {relative_path}"
    );
    assert!(
        !parsed.metadata.generated_at.trim().is_empty(),
        "missing generated timestamp for {relative_path}"
    );
    assert!(
        parsed.body.contains(marker),
        "leaf body should preserve marker {marker}: {}",
        parsed.body
    );
}

fn assert_directory_index(
    project: &Path,
    relative_path: &str,
    directory_path: &str,
    expected_markers: &[&str],
) {
    let rendered = read_project_file(project, relative_path);
    let parsed = parse_directory_index(&rendered)
        .unwrap_or_else(|| panic!("generated directory index should parse: {relative_path}"));
    assert_eq!(
        parsed.metadata.kind, "directory",
        "wrong metadata kind for {relative_path}"
    );
    assert_eq!(
        parsed.metadata.directory_path, directory_path,
        "wrong directory path for {relative_path}"
    );
    assert_eq!(
        parsed.metadata.model, MODEL,
        "wrong model for {relative_path}"
    );
    assert!(
        !parsed.metadata.child_input_hash.trim().is_empty(),
        "missing child input hash for {relative_path}"
    );
    for marker in expected_markers {
        assert!(
            parsed.body.contains(marker),
            "directory body should contain marker {marker}: {}",
            parsed.body
        );
    }
}

fn assert_count_level_stdout(stdout: &str, expected_fragments: &[&str]) {
    for fragment in expected_fragments {
        assert!(
            stdout.contains(fragment),
            "stdout should contain aggregate fragment `{fragment}`: {stdout}"
        );
    }
}

fn assert_safe_output(output: &str, forbidden_values: &[&str]) {
    for forbidden in forbidden_values {
        assert!(
            !output.contains(forbidden),
            "output must stay aggregate/redacted; leaked `{forbidden}` in {output}"
        );
    }
}

fn assert_generated_files_are_redacted(project: &Path, provider_base_url: &str) {
    for generated_file in generated_markdown_files(project) {
        let rendered = read_project_file(project, &generated_file);
        assert!(
            !rendered.contains(FAKE_SECRET),
            "generated markdown must not leak provider secrets in {generated_file}: {rendered}"
        );
        assert!(
            !rendered.contains(provider_base_url),
            "generated markdown must not leak raw provider URLs in {generated_file}: {rendered}"
        );
    }
}

fn generated_file_bytes(project: &Path) -> BTreeMap<String, Vec<u8>> {
    generated_markdown_files(project)
        .into_iter()
        .map(|relative_path| {
            let bytes = fs::read(project.join(&relative_path)).unwrap_or_else(|error| {
                panic!("generated file should be readable at {relative_path}: {error}")
            });
            (relative_path, bytes)
        })
        .collect()
}

fn generated_markdown_files(project: &Path) -> Vec<String> {
    let mut files = Vec::new();
    collect_generated_markdown_files(project, project, &mut files);
    files.sort();
    files
}

fn collect_generated_markdown_files(root: &Path, directory: &Path, files: &mut Vec<String>) {
    for entry in fs::read_dir(directory).expect("fixture directory should be readable") {
        let entry = entry.expect("fixture directory entry should be readable");
        let path = entry.path();
        if path.is_dir() {
            collect_generated_markdown_files(root, &path, files);
            continue;
        }

        let Some(file_name) = path.file_name().and_then(|file_name| file_name.to_str()) else {
            continue;
        };
        if file_name == "index.h.md" || file_name.ends_with(".h.md") {
            let relative_path = path
                .strip_prefix(root)
                .expect("generated file should be under project root")
                .display()
                .to_string();
            files.push(relative_path);
        }
    }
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

fn provider_config_json(server: &MockServer) -> String {
    format!(
        r#"
        {{
          "provider": {{
            "base_url": "{}/v1",
            "api_key": "{FAKE_SECRET}",
            "model": "{MODEL}",
            "parallelism": 1
          }}
        }}
        "#,
        server.uri()
    )
}

fn provider_config_json_with_max_tokens(server: &MockServer, max_tokens: usize) -> String {
    format!(
        r#"
        {{
          "provider": {{
            "base_url": "{}/v1",
            "api_key": "{FAKE_SECRET}",
            "model": "{MODEL}",
            "parallelism": 1,
            "max_tokens": {max_tokens}
          }}
        }}
        "#,
        server.uri()
    )
}

fn default_config_path(home: &Path) -> std::path::PathBuf {
    home.join(".config/kuusi/config.json")
}
