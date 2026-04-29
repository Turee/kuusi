use kuusi::{
    discovery::{discover_sources, SourceFile, SourceFileType},
    KuusiError,
};
use std::{fs, path::Path};
use tempfile::tempdir;

#[test]
fn discovers_recognized_sources_and_text_with_stable_metadata() {
    let dir = tempdir().expect("tempdir should be created");
    let root = dir.path();
    write_file(root.join(".gitignore"), "ignored_by_gitignore.rs\n*.log\n");
    write_file(root.join(".ignore"), "ignored_by_ignore.txt\n");
    write_file(root.join("README.md"), "project notes\n");
    write_file(root.join("notes.TXT"), "upper-case extension\n");
    write_file(root.join("src/main.rs"), "fn main() {}\n");
    write_file(root.join("src/lib.rs"), "pub fn answer() -> u8 { 42 }\n");
    write_file(
        root.join("src/ignored_by_gitignore.rs"),
        "must not be read\n",
    );
    write_file(root.join("ignored_by_ignore.txt"), "must not be read\n");
    write_file(root.join("debug.log"), "must not be read\n");
    write_file(root.join("image.bin"), "must not be read\n");
    write_file(root.join("index.h.md"), "generated root\n");
    write_file(root.join("docs/index.h.md"), "generated nested index\n");
    write_file(root.join("src/lib.rs.h.md"), "generated multi-dot\n");

    let first = discover_sources(root).expect("source discovery should succeed");
    let second = discover_sources(root).expect("repeat source discovery should succeed");

    assert_eq!(first, second, "discovery output should be deterministic");
    assert_relative_paths(
        &first,
        &["README.md", "notes.TXT", "src/lib.rs", "src/main.rs"],
    );

    assert_metadata(
        &first[0],
        root,
        "README.md",
        SourceFileType::Text,
        "project notes\n",
    );
    assert_metadata(
        &first[1],
        root,
        "notes.TXT",
        SourceFileType::Text,
        "upper-case extension\n",
    );
    assert_metadata(
        &first[2],
        root,
        "src/lib.rs",
        SourceFileType::Source,
        "pub fn answer() -> u8 { 42 }\n",
    );
    assert_metadata(
        &first[3],
        root,
        "src/main.rs",
        SourceFileType::Source,
        "fn main() {}\n",
    );
}

#[test]
fn empty_project_returns_empty_source_list() {
    let dir = tempdir().expect("tempdir should be created");

    let discovered = discover_sources(dir.path()).expect("empty project should be discoverable");

    assert!(
        discovered.is_empty(),
        "empty project should have no recognized files: {discovered:?}"
    );
}

#[test]
fn generated_header_markdown_is_skipped_before_markdown_classification() {
    let dir = tempdir().expect("tempdir should be created");
    let root = dir.path();
    write_file(root.join("index.h.md"), "generated root\n");
    write_file(root.join("nested/index.h.md"), "generated nested\n");
    write_file(root.join("src/lib.rs.h.md"), "generated multi-dot\n");
    write_file(root.join("docs/overview.md"), "human docs\n");

    let discovered = discover_sources(root).expect("source discovery should succeed");

    assert_relative_paths(&discovered, &["docs/overview.md"]);
    assert_metadata(
        &discovered[0],
        root,
        "docs/overview.md",
        SourceFileType::Text,
        "human docs\n",
    );
}

#[test]
fn discovery_error_for_missing_root_has_safe_operation_and_path_only() {
    let dir = tempdir().expect("tempdir should be created");
    let missing_root = dir.path().join("missing-sk-test-secret");

    let error = discover_sources(&missing_root).expect_err("missing root should fail");

    match &error {
        KuusiError::DiscoveryIo {
            operation,
            path,
            source: _,
        } => {
            assert_eq!(*operation, "canonicalize project root for discovery");
            assert_eq!(path, &missing_root);
        }
        other => panic!("expected DiscoveryIo, got {other:?}"),
    }

    let display = error.to_string();
    assert!(
        display.contains("canonicalize project root for discovery"),
        "display should include operation: {display}"
    );
    assert!(
        display.contains(&missing_root.display().to_string()),
        "display should include safe path: {display}"
    );
    assert!(
        !display.contains("must not be read"),
        "display must not include file contents: {display}"
    );
}

fn write_file(path: impl AsRef<Path>, contents: &str) {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("fixture parent should be created");
    }
    fs::write(path, contents).expect("fixture file should be written");
}

fn assert_relative_paths(files: &[SourceFile], expected: &[&str]) {
    let actual = files
        .iter()
        .map(|file| file.relative_path.display().to_string())
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
}

fn assert_metadata(
    file: &SourceFile,
    project_root: &Path,
    relative_path: &str,
    expected_type: SourceFileType,
    contents: &str,
) {
    let root = fs::canonicalize(project_root).expect("fixture root should canonicalize");
    let expected_absolute = root.join(relative_path);

    assert_eq!(file.absolute_path, expected_absolute);
    assert_eq!(file.relative_path, Path::new(relative_path));
    assert_eq!(file.file_type, expected_type);
    assert_eq!(file.byte_len, contents.len() as u64);
    assert_eq!(file.blake3, blake3::hash(contents.as_bytes()).to_string());
}
