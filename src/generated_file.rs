use std::{
    io::{self, Write},
    path::Path,
};

use tempfile::NamedTempFile;

use crate::{KuusiError, Result};

/// Write a generated markdown file via a same-directory temporary file and atomic persist.
///
/// Callers provide a human-readable operation label so diagnostics distinguish which
/// generation phase failed (for example, leaf headers vs directory indexes). The final
/// path is not replaced until all bytes are written and flushed successfully.
pub fn write_generated_file(
    path: impl AsRef<Path>,
    contents: impl AsRef<[u8]>,
    operation: &'static str,
) -> Result<()> {
    let path = path.as_ref();
    let parent = target_parent(path).map_err(|source| KuusiError::GeneratedHeaderWrite {
        operation,
        path: path.to_path_buf(),
        source,
    })?;

    let mut temp =
        NamedTempFile::new_in(parent).map_err(|source| KuusiError::GeneratedHeaderWrite {
            operation,
            path: path.to_path_buf(),
            source,
        })?;

    temp.as_file_mut()
        .write_all(contents.as_ref())
        .and_then(|_| temp.as_file_mut().flush())
        .map_err(|source| KuusiError::GeneratedHeaderWrite {
            operation,
            path: path.to_path_buf(),
            source,
        })?;

    temp.persist(path)
        .map_err(|error| KuusiError::GeneratedHeaderWrite {
            operation,
            path: path.to_path_buf(),
            source: error.error,
        })?;

    Ok(())
}

fn target_parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "generated file target must include a parent directory",
            )
        })
}
