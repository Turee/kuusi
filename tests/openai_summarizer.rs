use std::{num::NonZeroUsize, path::Path};

use kuusi::{
    config::ProviderConfig,
    diagnostics::REDACTED_SECRET,
    summarizer::{
        chat_completions_url, DirectoryIndexRequest, FileSummaryRequest, OpenAiCompatibleSummarizer,
    },
    KuusiError,
};
use serde_json::json;
use url::Url;
use wiremock::{
    matchers::{body_partial_json, body_string_contains, header, method, path},
    Mock, MockServer, ResponseTemplate,
};

const FAKE_API_KEY: &str = "sk-test-secret-do-not-print";
const MODEL: &str = "test-model";

#[test]
fn chat_completions_url_preserves_v1_with_and_without_trailing_slash() {
    let without_trailing = Url::parse("http://provider.example/v1").expect("valid URL");
    let with_trailing = Url::parse("http://provider.example/v1/").expect("valid URL");

    assert_eq!(
        chat_completions_url(&without_trailing).as_str(),
        "http://provider.example/v1/chat/completions"
    );
    assert_eq!(
        chat_completions_url(&with_trailing).as_str(),
        "http://provider.example/v1/chat/completions"
    );
}

#[tokio::test]
async fn summarize_file_sends_expected_request_shape_and_returns_markdown_exactly() {
    let server = MockServer::start().await;
    let markdown = "## Purpose\nReads input.\n\n## Inputs\nA file.\n\n## Outputs\nMarkdown.\n\n## State mutations\nNone.\n";
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header(
            "authorization",
            format!("Bearer {FAKE_API_KEY}").as_str(),
        ))
        .and(header("content-type", "application/json"))
        .and(body_partial_json(json!({
            "model": MODEL,
            "reasoning_effort": "medium"
        })))
        .and(body_string_contains("system"))
        .and(body_string_contains("summarize code modules"))
        .and(body_string_contains(
            "concise header of what this file is about",
        ))
        .and(body_string_contains("## Purpose"))
        .and(body_string_contains("## Inputs"))
        .and(body_string_contains("## Outputs"))
        .and(body_string_contains("## State mutations"))
        .and(body_string_contains("src/main.rs"))
        .and(body_string_contains("caller supplied context"))
        .and(body_string_contains("fn main() {}"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [
                {
                    "message": {
                        "content": markdown
                    }
                }
            ]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let summarizer = summarizer_for(&server, "/v1");
    let request = FileSummaryRequest::new(
        Path::new("src/main.rs"),
        "fn main() {}",
        "caller supplied context",
    );

    let summary = summarizer
        .summarize_file(&request)
        .await
        .expect("provider summary should succeed");

    assert_eq!(summary, markdown);
}

#[tokio::test]
async fn summarize_directory_index_sends_navigation_prompt_child_bundle_and_returns_markdown() {
    let server = MockServer::start().await;
    let markdown = "# src navigation\nInspect lib.rs first.\n";
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header(
            "authorization",
            format!("Bearer {FAKE_API_KEY}").as_str(),
        ))
        .and(header("content-type", "application/json"))
        .and(body_partial_json(json!({
            "model": MODEL,
            "reasoning_effort": "medium"
        })))
        .and(body_string_contains("navigation guide"))
        .and(body_string_contains("what to inspect first"))
        .and(body_string_contains("do not invent behavior"))
        .and(body_string_contains(
            "Generate a directory navigation guide.",
        ))
        .and(body_string_contains("Directory path: src"))
        .and(body_string_contains("Child: src/lib.rs"))
        .and(body_string_contains("Library entry point."))
        .and(body_string_contains("Child: src/nested"))
        .and(body_string_contains("# nested navigation"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [
                {
                    "message": {
                        "content": markdown
                    }
                }
            ]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let summarizer = summarizer_for(&server, "/v1");
    let request = DirectoryIndexRequest::new(
        "src",
        [
            ("src/lib.rs", "## Purpose\nLibrary entry point."),
            ("src/nested", "# nested navigation"),
        ],
    );

    let summary = summarizer
        .summarize_directory_index(&request)
        .await
        .expect("directory index summary should succeed");

    assert_eq!(summary, markdown);
}

#[tokio::test]
async fn summarize_directory_index_accepts_empty_child_bundle_when_called_directly() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(body_string_contains(
            "Directory has no direct child summaries or indexes.",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [
                {
                    "message": {
                        "content": "# empty navigation\n"
                    }
                }
            ]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let summarizer = summarizer_for(&server, "/v1");
    let summary = summarizer
        .summarize_directory_index(&DirectoryIndexRequest::new(
            "empty",
            Vec::<(&str, &str)>::new(),
        ))
        .await
        .expect("direct empty bundle request should still be well-formed");

    assert_eq!(summary, "# empty navigation\n");
}

#[tokio::test]
async fn directory_provider_errors_use_directory_operation_and_redact_secret() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(503)
                .set_body_string(format!("upstream exploded for token {FAKE_API_KEY}")),
        )
        .mount(&server)
        .await;

    let summarizer = summarizer_for(&server, "/v1");
    let error = summarizer
        .summarize_directory_index(&DirectoryIndexRequest::new(
            "src",
            [("src/lib.rs", "## Purpose")],
        ))
        .await
        .expect_err("directory provider failure should be surfaced");

    match &error {
        KuusiError::ProviderStatus {
            operation,
            status,
            body,
            ..
        } => {
            assert_eq!(*operation, "generate directory index");
            assert_eq!(*status, 503);
            assert!(body.contains(REDACTED_SECRET));
            assert!(!body.contains(FAKE_API_KEY));
        }
        other => panic!("expected ProviderStatus, got {other:?}"),
    }
    assert_display_redacts_secret(&error);
}

#[tokio::test]
async fn directory_missing_content_uses_directory_operation_label() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "choices": [] })))
        .mount(&server)
        .await;

    let summarizer = summarizer_for(&server, "/v1");
    let error = summarizer
        .summarize_directory_index(&DirectoryIndexRequest::new(
            "src",
            [("src/lib.rs", "## Purpose")],
        ))
        .await
        .expect_err("missing directory content should fail");

    match &error {
        KuusiError::ProviderMissingContent {
            operation, reason, ..
        } => {
            assert_eq!(*operation, "generate directory index");
            assert_eq!(*reason, "response choices array is empty");
        }
        other => panic!("expected ProviderMissingContent, got {other:?}"),
    }
}

#[test]
fn directory_index_request_sorts_children_by_path_for_deterministic_bundles() {
    let request = DirectoryIndexRequest::new(
        "src",
        [
            ("src/zeta.rs", "z"),
            ("src/alpha.rs", "a"),
            ("src/nested", "n"),
        ],
    );

    let paths = request
        .children
        .iter()
        .map(|child| child.path.as_path())
        .collect::<Vec<_>>();

    assert_eq!(
        paths,
        vec![
            Path::new("src/alpha.rs"),
            Path::new("src/nested"),
            Path::new("src/zeta.rs")
        ]
    );
}

#[tokio::test]
async fn directory_invalid_json_response_uses_directory_operation_and_redacts_secret() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(format!("not JSON and contains {FAKE_API_KEY}")),
        )
        .mount(&server)
        .await;

    let summarizer = summarizer_for(&server, "/v1");
    let error = summarizer
        .summarize_directory_index(&DirectoryIndexRequest::new(
            "src",
            [("src/lib.rs", "## Purpose")],
        ))
        .await
        .expect_err("invalid JSON should fail for directory indexes");

    match &error {
        KuusiError::ProviderInvalidResponse {
            operation,
            body,
            reason,
            ..
        } => {
            assert_eq!(*operation, "generate directory index");
            assert!(
                reason.contains("expected") || reason.contains("EOF"),
                "serde reason should be actionable: {reason}"
            );
            assert!(body.contains(REDACTED_SECRET));
            assert!(!body.contains(FAKE_API_KEY));
        }
        other => panic!("expected ProviderInvalidResponse, got {other:?}"),
    }
    assert_display_redacts_secret(&error);
}

#[tokio::test]
async fn directory_transport_error_uses_directory_operation_and_redacts_secret() {
    let summarizer =
        OpenAiCompatibleSummarizer::new(provider_config("http://127.0.0.1:9/v1".to_owned()));

    let error = summarizer
        .summarize_directory_index(&DirectoryIndexRequest::new(
            "src",
            [("src/lib.rs", "## Purpose")],
        ))
        .await
        .expect_err("unreachable provider should fail through transport diagnostics");

    match &error {
        KuusiError::ProviderTransport {
            operation, message, ..
        } => {
            assert_eq!(*operation, "generate directory index");
            assert!(!message.contains(FAKE_API_KEY));
        }
        other => panic!("expected ProviderTransport, got {other:?}"),
    }
    assert!(!error.to_string().contains(FAKE_API_KEY));
}

#[tokio::test]
async fn summarize_file_accepts_base_url_with_trailing_slash() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "choices": [
                {
                    "message": {
                        "content": "## Purpose\nOk\n"
                    }
                }
            ]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let summarizer = summarizer_for(&server, "/v1/");
    let request = FileSummaryRequest::new("src/lib.rs", "pub fn ok() {}", "context");

    let summary = summarizer
        .summarize_file(&request)
        .await
        .expect("trailing slash provider URL should be joined correctly");

    assert_eq!(summary, "## Purpose\nOk\n");
}

#[tokio::test]
async fn non_success_provider_status_redacts_response_body_secret() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(401).set_body_string(format!(
            "upstream rejected Authorization: Bearer {FAKE_API_KEY}"
        )))
        .mount(&server)
        .await;

    let summarizer = summarizer_for(&server, "/v1");
    let error = summarizer
        .summarize_file(&FileSummaryRequest::new("src/lib.rs", "content", "context"))
        .await
        .expect_err("non-2xx status should fail");

    match &error {
        KuusiError::ProviderStatus { status, body, .. } => {
            assert_eq!(*status, 401);
            assert!(body.contains(REDACTED_SECRET));
            assert!(!body.contains(FAKE_API_KEY));
        }
        other => panic!("expected ProviderStatus, got {other:?}"),
    }
    assert_display_redacts_secret(&error);
}

#[tokio::test]
async fn invalid_json_response_becomes_explicit_provider_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not valid JSON"))
        .mount(&server)
        .await;

    let summarizer = summarizer_for(&server, "/v1");
    let error = summarizer
        .summarize_file(&FileSummaryRequest::new("src/lib.rs", "content", "context"))
        .await
        .expect_err("invalid JSON should fail");

    match &error {
        KuusiError::ProviderInvalidResponse { reason, body, .. } => {
            assert!(
                reason.contains("expected") || reason.contains("EOF"),
                "serde reason should be actionable: {reason}"
            );
            assert_eq!(body, "not valid JSON");
        }
        other => panic!("expected ProviderInvalidResponse, got {other:?}"),
    }
}

#[tokio::test]
async fn missing_null_and_empty_assistant_content_are_rejected() {
    for (body, expected_reason) in [
        (json!({ "choices": [] }), "response choices array is empty"),
        (
            json!({ "choices": [{ "message": { "content": null } }] }),
            "first choice message content is missing or null",
        ),
        (
            json!({ "choices": [{ "message": { "content": "   \n\t" } }] }),
            "first choice message content is empty",
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;

        let summarizer = summarizer_for(&server, "/v1");
        let error = summarizer
            .summarize_file(&FileSummaryRequest::new("src/lib.rs", "content", "context"))
            .await
            .expect_err("missing or empty content should fail");

        match &error {
            KuusiError::ProviderMissingContent { reason, .. } => {
                assert_eq!(*reason, expected_reason);
            }
            other => panic!("expected ProviderMissingContent, got {other:?}"),
        }
    }
}

fn summarizer_for(server: &MockServer, suffix: &str) -> OpenAiCompatibleSummarizer {
    OpenAiCompatibleSummarizer::new(provider_config(format!("{}{suffix}", server.uri())))
}

fn provider_config(base_url: String) -> ProviderConfig {
    ProviderConfig {
        base_url: Url::parse(&base_url).expect("mock provider URL should parse"),
        api_key: FAKE_API_KEY.to_owned(),
        model: MODEL.to_owned(),
        parallelism: NonZeroUsize::new(4).expect("parallelism should be non-zero"),
        max_tokens: NonZeroUsize::new(120_000).expect("max_tokens should be non-zero"),
        reasoning_effort: "medium".to_owned(),
    }
}

fn assert_display_redacts_secret(error: &KuusiError) {
    let display = error.to_string();
    assert!(
        display.contains(REDACTED_SECRET),
        "display should include redacted marker: {display}"
    );
    assert!(
        !display.contains(FAKE_API_KEY),
        "display must not include fake API key: {display}"
    );
}
