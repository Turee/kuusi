use std::{num::NonZeroUsize, path::PathBuf};

use kuusi::{
    config::ProviderConfig,
    directory_index::{
        candidate_directory_order, current_directory_index_metadata, directory_child_input_hash,
        directory_index_path, is_current_directory_index, parse_directory_index,
        provider_identity_hash, render_directory_index,
    },
    discovery::{SourceFile, SourceFileType},
};
use url::Url;

const PROMPT: &str = "Summarize this directory from child summaries.";
const MODEL: &str = "test-model";
const API_KEY: &str = "sk-test-secret-do-not-print";
const BASE_URL: &str = "https://llm.example.test/v1";

#[test]
fn directory_index_path_places_index_h_md_beside_directory() {
    assert_eq!(directory_index_path("."), PathBuf::from("index.h.md"));
    assert_eq!(
        directory_index_path("src/nested"),
        PathBuf::from("src/nested/index.h.md")
    );
}

#[test]
fn render_and_parse_round_trip_preserves_directory_metadata_and_body() {
    let provider = provider_config(BASE_URL, API_KEY, MODEL);
    let child_hash = directory_child_input_hash([
        (PathBuf::from("src/lib.rs.h.md"), "## Purpose\nLibrary.\n"),
        (PathBuf::from("src/cli.rs.h.md"), "## Purpose\nCLI.\n"),
    ]);
    let metadata = current_directory_index_metadata("src", &provider, PROMPT, child_hash.clone());
    let body = "## Guide\nStart with lib.rs, then cli.rs.\n";

    let rendered = render_directory_index(&metadata, body);
    let parsed = parse_directory_index(&rendered).expect("rendered index should parse");

    assert_eq!(parsed.metadata, metadata);
    assert_eq!(parsed.body, body);
    assert_eq!(parsed.metadata.kuusi_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(parsed.metadata.kind, "directory");
    assert_eq!(parsed.metadata.directory_path, "src");
    assert_eq!(parsed.metadata.child_input_hash, child_hash);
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
fn current_directory_index_matches_directory_prompt_provider_model_and_children() {
    let provider = provider_config(BASE_URL, API_KEY, MODEL);
    let child_hash =
        directory_child_input_hash([(PathBuf::from("README.md.h.md"), "## Guide\nRead me.\n")]);
    let rendered = render_directory_index(
        &current_directory_index_metadata(".", &provider, PROMPT, child_hash.clone()),
        "## Guide\nRoot.\n",
    );

    assert!(is_current_directory_index(
        &rendered,
        ".",
        &provider,
        PROMPT,
        &child_hash
    ));
    assert!(!is_current_directory_index(
        &rendered,
        "src",
        &provider,
        PROMPT,
        &child_hash
    ));
    assert!(!is_current_directory_index(
        &rendered,
        ".",
        &provider,
        "Different prompt",
        &child_hash
    ));
    assert!(!is_current_directory_index(
        &rendered,
        ".",
        &provider_config("https://other-provider.example/v1", API_KEY, MODEL),
        PROMPT,
        &child_hash
    ));
    assert!(!is_current_directory_index(
        &rendered,
        ".",
        &provider_config(BASE_URL, API_KEY, "other-model"),
        PROMPT,
        &child_hash
    ));
    assert!(!is_current_directory_index(
        &rendered,
        ".",
        &provider,
        PROMPT,
        &directory_child_input_hash([(PathBuf::from("README.md.h.md"), "changed")])
    ));
}

#[test]
fn rendered_front_matter_omits_api_key_and_raw_provider_url() {
    let provider = provider_config(BASE_URL, API_KEY, MODEL);
    let metadata = current_directory_index_metadata(
        "src",
        &provider,
        PROMPT,
        directory_child_input_hash([(PathBuf::from("src/lib.rs.h.md"), "## Purpose\nLibrary.\n")]),
    );

    let rendered = render_directory_index(&metadata, "## Guide\nLibrary navigation.\n");
    let front_matter = front_matter(&rendered);

    assert!(front_matter.contains("provider_identity_hash:"));
    assert!(front_matter.contains("model: test-model"));
    assert!(!front_matter.contains(API_KEY));
    assert!(!front_matter.contains(BASE_URL));
    assert!(!rendered.contains(API_KEY));
}

#[test]
fn child_input_hash_is_order_independent_and_changes_with_path_or_contents() {
    let left = directory_child_input_hash([
        (PathBuf::from("src/a.rs.h.md"), "## Purpose\nA.\n"),
        (
            PathBuf::from("src/nested/index.h.md"),
            "## Guide\nNested.\n",
        ),
    ]);
    let reordered = directory_child_input_hash([
        (
            PathBuf::from("src/nested/index.h.md"),
            "## Guide\nNested.\n",
        ),
        (PathBuf::from("src/a.rs.h.md"), "## Purpose\nA.\n"),
    ]);
    let changed_contents = directory_child_input_hash([
        (PathBuf::from("src/a.rs.h.md"), "## Purpose\nA changed.\n"),
        (
            PathBuf::from("src/nested/index.h.md"),
            "## Guide\nNested.\n",
        ),
    ]);
    let changed_path = directory_child_input_hash([
        (PathBuf::from("src/renamed.rs.h.md"), "## Purpose\nA.\n"),
        (
            PathBuf::from("src/nested/index.h.md"),
            "## Guide\nNested.\n",
        ),
    ]);

    assert_eq!(left, reordered);
    assert_ne!(left, changed_contents);
    assert_ne!(left, changed_path);
}

#[test]
fn malformed_or_mismatched_directory_indexes_are_stale_not_panics() {
    let provider = provider_config(BASE_URL, API_KEY, MODEL);
    let child_hash =
        directory_child_input_hash([(PathBuf::from("README.md.h.md"), "## Guide\nRead me.\n")]);
    let current = current_directory_index_metadata(".", &provider, PROMPT, child_hash.clone());

    let mut wrong_version = current.clone();
    wrong_version.kuusi_version = "0.0.0".to_owned();
    let mut wrong_kind = current.clone();
    wrong_kind.kind = "file".to_owned();
    let mut missing_generated_at = current.clone();
    missing_generated_at.generated_at.clear();

    let stale_indexes = [
        "## Guide\nNo front matter.\n".to_owned(),
        "---\nkuusi_version: 0.1.0\nkind: directory\n".to_owned(),
        "---\n: not yaml\n---\n## Guide\nInvalid YAML.\n".to_owned(),
        render_directory_index(&wrong_version, "## Guide\nWrong version.\n"),
        render_directory_index(&wrong_kind, "## Guide\nWrong kind.\n"),
        "---\nkuusi_version: 0.1.0\nkind: directory\ndirectory_path: .\n---\n## Guide\nMissing fields.\n".to_owned(),
        render_directory_index(&missing_generated_at, "## Guide\nMissing timestamp.\n"),
    ];

    for index in stale_indexes {
        assert!(
            !is_current_directory_index(&index, ".", &provider, PROMPT, &child_hash),
            "malformed or mismatched index should be stale: {index:?}"
        );
    }
}

#[test]
fn candidate_directory_order_is_leaf_to_root_and_deduplicated() {
    let sources = vec![
        source_file("src/lib.rs", "pub mod cli;"),
        source_file("src/nested/deep.rs", "pub fn deep() {}"),
        source_file("README.md", "Project notes\n"),
        source_file("src/nested/sibling.rs", "pub fn sibling() {}"),
    ];

    let ordered = candidate_directory_order(&sources);

    assert_eq!(
        ordered,
        vec![
            PathBuf::from("src/nested"),
            PathBuf::from("src"),
            PathBuf::from("."),
        ]
    );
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
        .expect("rendered index should start with front matter");
    let end = rest
        .find("\n---\n")
        .expect("rendered index should close front matter");
    &rest[..end]
}
