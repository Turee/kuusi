// Opt in only when real provider credentials are intentionally available:
// KUUSI_RUN_LIVE_PROVIDER_SMOKE=1 cargo test --test live_provider_smoke -- --nocapture
//
// This smoke test deliberately does not override HOME. When enabled, the compiled
// binary reads ~/.config/kuusi/config.json exactly like normal product usage.

use assert_cmd::Command;
use kuusi::{directory_index::parse_directory_index, header::parse_file_header};
use std::{env, fs, path::Path};
use tempfile::tempdir;

const OPT_IN_ENV: &str = "KUUSI_RUN_LIVE_PROVIDER_SMOKE";
const README_SOURCE: &str = "# Live provider smoke fixture\n\nA tiny project used to verify kuusi's configured provider path.\n";

fn kuusi() -> Command {
    Command::cargo_bin("kuusi").expect("kuusi binary should build")
}

#[test]
fn live_provider_smoke_indexes_tiny_project_when_explicitly_enabled() {
    if env::var(OPT_IN_ENV).as_deref() != Ok("1") {
        eprintln!(
            "skipping live provider smoke; set {OPT_IN_ENV}=1 to use the real ~/.config/kuusi/config.json provider"
        );
        return;
    }

    let project = tempdir().expect("temp project should be created");
    write_project_file(project.path(), "README.md", README_SOURCE);

    let output = kuusi()
        .arg("index")
        .current_dir(project.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let stdout = String::from_utf8(output.stdout).expect("stdout should be UTF-8");
    let stderr = String::from_utf8(output.stderr).expect("stderr should be UTF-8");

    assert!(
        stderr.is_empty(),
        "successful live smoke should not emit failure diagnostics: {stderr}"
    );
    assert_count_level_stdout(
        &stdout,
        &[
            "1 recognized source/text files discovered",
            "provider summaries requested: 1",
            "provider summaries completed: 1",
            "leaf headers generated: 1",
            "leaf headers skipped unchanged: 0",
            "directory provider summaries requested: 1",
            "directory provider summaries completed: 1",
            "directory indexes generated: 1",
            "directory indexes skipped unchanged: 0",
            "failures: 0",
        ],
    );

    let leaf_markdown = read_project_file(project.path(), "README.md.h.md");
    let leaf = parse_file_header(&leaf_markdown)
        .unwrap_or_else(|| panic!("README.md.h.md should parse as a generated leaf header"));
    assert_eq!(leaf.metadata.kind, "file");
    assert_eq!(leaf.metadata.source_path, "README.md");
    assert_eq!(leaf.metadata.source_type, "text");
    assert!(
        !leaf.body.trim().is_empty(),
        "live provider should return non-empty leaf markdown"
    );

    let root_markdown = read_project_file(project.path(), "index.h.md");
    let root = parse_directory_index(&root_markdown)
        .unwrap_or_else(|| panic!("index.h.md should parse as a generated directory index"));
    assert_eq!(root.metadata.kind, "directory");
    assert_eq!(root.metadata.directory_path, ".");
    assert!(
        !root.body.trim().is_empty(),
        "live provider should return non-empty root directory markdown"
    );

    assert_safe_text("stdout", &stdout);
    assert_safe_text("stderr", &stderr);
    assert_safe_text("README.md.h.md", &leaf_markdown);
    assert_safe_text("index.h.md", &root_markdown);
}

fn write_project_file(project: &Path, relative_path: &str, contents: &str) {
    let path = project.join(relative_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("project fixture parent should be created");
    }
    fs::write(path, contents).expect("project fixture should be written");
}

fn read_project_file(project: &Path, relative_path: &str) -> String {
    fs::read_to_string(project.join(relative_path)).unwrap_or_else(|error| {
        panic!("{relative_path} should be readable as generated markdown: {error}")
    })
}

fn assert_count_level_stdout(stdout: &str, expected: &[&str]) {
    for fragment in expected {
        assert!(
            stdout.contains(fragment),
            "stdout should include `{fragment}`: {stdout}"
        );
    }
}

fn assert_safe_text(label: &str, text: &str) {
    let lowered = text.to_ascii_lowercase();
    for forbidden in [
        "sk-",
        "bearer ",
        "authorization",
        "api_key",
        "provider.base_url",
        "base_url",
        "http://",
        "https://",
    ] {
        assert!(
            !lowered.contains(forbidden),
            "{label} must not contain obvious secret or raw provider URL marker `{forbidden}`"
        );
    }
}
