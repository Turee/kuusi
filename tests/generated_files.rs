use std::{fs, io::ErrorKind};

use kuusi::{generated_file::write_generated_file, KuusiError};
use tempfile::tempdir;

#[test]
fn generated_file_writer_replaces_existing_file_with_exact_new_bytes() {
    let temp = tempdir().expect("tempdir should be created");
    let target = temp.path().join("source.rs.h.md");
    fs::write(&target, "old-content-with-trailing-bytes")
        .expect("existing generated file should be written");

    write_generated_file(&target, "new\n", "replace generated leaf header")
        .expect("generated file should be atomically replaced");

    assert_eq!(
        fs::read_to_string(&target).expect("target should be readable"),
        "new\n",
        "replacement should contain exactly the new bytes with no old suffix"
    );
}

#[test]
fn generated_file_writer_reports_missing_parent_as_generated_write_error() {
    let temp = tempdir().expect("tempdir should be created");
    let target = temp.path().join("missing-parent/source.rs.h.md");

    let error = write_generated_file(&target, "new\n", "replace generated leaf header")
        .expect_err("missing parent should fail as generated-write diagnostic");

    match error {
        KuusiError::GeneratedHeaderWrite {
            operation,
            path,
            source,
        } => {
            assert_eq!(operation, "replace generated leaf header");
            assert_eq!(path, target);
            assert_eq!(source.kind(), ErrorKind::NotFound);
        }
        other => panic!("expected GeneratedHeaderWrite, got {other:?}"),
    }
    assert!(
        !temp.path().join("missing-parent").exists(),
        "writer should not create unrelated missing parents"
    );
}

#[test]
fn generated_file_writer_reports_parentless_target_as_generated_write_error() {
    let target = std::path::PathBuf::from("source.rs.h.md");

    let error = write_generated_file(&target, "new\n", "replace generated leaf header")
        .expect_err("parentless target should fail as generated-write diagnostic");

    match error {
        KuusiError::GeneratedHeaderWrite {
            operation,
            path,
            source,
        } => {
            assert_eq!(operation, "replace generated leaf header");
            assert_eq!(path, target);
            assert_eq!(source.kind(), ErrorKind::InvalidInput);
            assert!(source
                .to_string()
                .contains("generated file target must include a parent directory"));
        }
        other => panic!("expected GeneratedHeaderWrite, got {other:?}"),
    }
}

#[test]
fn generated_file_writer_reports_persist_failure_without_replacing_target() {
    let temp = tempdir().expect("tempdir should be created");
    let target = temp.path().join("source.rs.h.md");
    fs::create_dir(&target).expect("directory target should be created");

    let error = write_generated_file(&target, "new\n", "replace generated leaf header")
        .expect_err("persisting over a directory should fail");

    match error {
        KuusiError::GeneratedHeaderWrite {
            operation,
            path,
            source,
        } => {
            assert_eq!(operation, "replace generated leaf header");
            assert_eq!(path, target);
            assert!(
                matches!(
                    source.kind(),
                    ErrorKind::AlreadyExists
                        | ErrorKind::IsADirectory
                        | ErrorKind::PermissionDenied
                        | ErrorKind::Other
                ),
                "unexpected persist error kind: {:?}",
                source.kind()
            );
        }
        other => panic!("expected GeneratedHeaderWrite, got {other:?}"),
    }
    assert!(
        target.is_dir(),
        "failed persist should leave target untouched"
    );
}
