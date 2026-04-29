use std::{num::NonZeroUsize, path::PathBuf};

use kuusi::{
    config::ProviderConfig,
    discovery::{SourceFile, SourceFileType},
    header::{
        current_file_header_metadata, is_current_file_header, leaf_header_path, parse_file_header,
        provider_identity_hash, render_file_header,
    },
};
use url::Url;

const PROMPT: &str = "Summarize with Purpose, Inputs, Outputs, and State mutations.";
const MODEL: &str = "test-model";
const API_KEY: &str = "sk-test-secret-do-not-print";
const BASE_URL: &str = "https://llm.example.test/v1";

#[test]
fn leaf_header_path_appends_h_md_beside_source_for_boundary_file_names() {
    assert_eq!(
        leaf_header_path("src/lib.rs"),
        PathBuf::from("src/lib.rs.h.md")
    );
    assert_eq!(
        leaf_header_path("README.md"),
        PathBuf::from("README.md.h.md")
    );
    assert_eq!(
        leaf_header_path("Dockerfile"),
        PathBuf::from("Dockerfile.h.md")
    );
}

#[test]
fn render_and_parse_round_trip_preserves_metadata_and_provider_markdown_body() {
    let source = source_file("src/lib.rs", "pub fn answer() -> u8 { 42 }");
    let provider = provider_config(BASE_URL, API_KEY, MODEL);
    let metadata = current_file_header_metadata(&source, &provider, PROMPT);
    let body = "## Purpose\nAnswers.\n\n## Inputs\nNone.\n\n## Outputs\nAn integer.\n\n## State mutations\nNone.\n";

    let rendered = render_file_header(&metadata, body);
    let parsed = parse_file_header(&rendered).expect("rendered header should parse");

    assert_eq!(parsed.metadata, metadata);
    assert_eq!(parsed.body, body);
    assert_eq!(parsed.metadata.kuusi_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(parsed.metadata.kind, "file");
    assert_eq!(parsed.metadata.source_path, "src/lib.rs");
    assert_eq!(parsed.metadata.source_hash, source.blake3);
    assert_eq!(parsed.metadata.model, MODEL);
    assert_eq!(
        parsed.metadata.provider_identity_hash,
        provider_identity_hash(&provider)
    );
    assert!(
        !parsed.metadata.generated_at.trim().is_empty(),
        "generated_at should be present"
    );
}

#[test]
fn current_header_matches_source_prompt_provider_identity_and_model() {
    let source = source_file("src/lib.rs", "pub fn answer() -> u8 { 42 }");
    let provider = provider_config(BASE_URL, API_KEY, MODEL);
    let metadata = current_file_header_metadata(&source, &provider, PROMPT);
    let rendered = render_file_header(&metadata, "## Purpose\nCurrent.\n");

    assert!(is_current_file_header(
        &rendered, &source, &provider, PROMPT
    ));
    assert!(!is_current_file_header(
        &rendered,
        &source_file("src/lib.rs", "pub fn answer() -> u8 { 43 }"),
        &provider,
        PROMPT
    ));
    assert!(!is_current_file_header(
        &rendered,
        &source_file("src/renamed.rs", "pub fn answer() -> u8 { 42 }"),
        &provider,
        PROMPT
    ));
    assert!(!is_current_file_header(
        &rendered,
        &source,
        &provider,
        "Summarize with a different prompt."
    ));
    assert!(!is_current_file_header(
        &rendered,
        &source,
        &provider_config("https://other-provider.example/v1", API_KEY, MODEL),
        PROMPT
    ));
    assert!(!is_current_file_header(
        &rendered,
        &source,
        &provider_config(BASE_URL, API_KEY, "other-model"),
        PROMPT
    ));
}

#[test]
fn malformed_or_mismatched_headers_are_stale_not_panics() {
    let source = source_file("src/lib.rs", "pub fn answer() -> u8 { 42 }");
    let provider = provider_config(BASE_URL, API_KEY, MODEL);
    let current = current_file_header_metadata(&source, &provider, PROMPT);

    let mut wrong_version = current.clone();
    wrong_version.kuusi_version = "0.0.0".to_owned();
    let mut wrong_kind = current.clone();
    wrong_kind.kind = "directory".to_owned();
    let mut missing_generated_at = current.clone();
    missing_generated_at.generated_at.clear();

    let stale_headers = [
        "## Purpose\nNo front matter.\n".to_owned(),
        "---\nkuusi_version: 0.1.0\nkind: file\n".to_owned(),
        "---\n: not yaml\n---\n## Purpose\nInvalid YAML.\n".to_owned(),
        render_file_header(&wrong_version, "## Purpose\nWrong version.\n"),
        render_file_header(&wrong_kind, "## Purpose\nWrong kind.\n"),
        "---\nkuusi_version: 0.1.0\nkind: file\nsource_path: src/lib.rs\n---\n## Purpose\nMissing fields.\n".to_owned(),
        render_file_header(&missing_generated_at, "## Purpose\nMissing timestamp.\n"),
    ];

    for header in stale_headers {
        assert!(
            !is_current_file_header(&header, &source, &provider, PROMPT),
            "malformed or mismatched header should be stale: {header:?}"
        );
    }
}

#[test]
fn rendered_front_matter_omits_api_key_and_raw_provider_url() {
    let source = source_file("README.md", "Project notes\n");
    let provider = provider_config(BASE_URL, API_KEY, MODEL);
    let metadata = current_file_header_metadata(&source, &provider, PROMPT);

    let rendered = render_file_header(&metadata, "## Purpose\nDocuments the project.\n");
    let front_matter = front_matter(&rendered);

    assert!(front_matter.contains("provider_identity_hash:"));
    assert!(front_matter.contains("model: test-model"));
    assert!(!front_matter.contains(API_KEY));
    assert!(!front_matter.contains(BASE_URL));
    assert!(!rendered.contains(API_KEY));
}

#[test]
fn api_key_changes_do_not_change_provider_identity_or_staleness() {
    let source = source_file("src/lib.rs", "pub fn answer() -> u8 { 42 }");
    let provider = provider_config(BASE_URL, API_KEY, MODEL);
    let provider_with_new_key = provider_config(BASE_URL, "sk-other-secret", MODEL);
    let rendered = render_file_header(
        &current_file_header_metadata(&source, &provider, PROMPT),
        "## Purpose\nCurrent.\n",
    );

    assert_eq!(
        provider_identity_hash(&provider),
        provider_identity_hash(&provider_with_new_key)
    );
    assert!(is_current_file_header(
        &rendered,
        &source,
        &provider_with_new_key,
        PROMPT
    ));
}

fn source_file(relative_path: &str, contents: &str) -> SourceFile {
    SourceFile {
        absolute_path: PathBuf::from("/fixture/project").join(relative_path),
        relative_path: PathBuf::from(relative_path),
        file_type: if relative_path.ends_with(".md") {
            SourceFileType::Text
        } else {
            SourceFileType::Source
        },
        byte_len: contents.len() as u64,
        blake3: blake3::hash(contents.as_bytes()).to_string(),
    }
}

fn provider_config(base_url: &str, api_key: &str, model: &str) -> ProviderConfig {
    ProviderConfig {
        base_url: Url::parse(base_url).expect("provider URL should parse"),
        api_key: api_key.to_owned(),
        model: model.to_owned(),
        parallelism: NonZeroUsize::new(4).expect("parallelism should be non-zero"),
        max_tokens: NonZeroUsize::new(120_000).expect("max_tokens should be non-zero"),
        reasoning_effort: "medium".to_owned(),
    }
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
