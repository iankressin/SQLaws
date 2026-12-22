use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Read};
use std::path::{Component, Path};

const REFERENCE_LIMIT: u64 = 4 * 1024 * 1024;

/// # Errors
/// Returns an I/O error for a non-local or invalid SQL path, non-regular file, invalid UTF-8,
/// or a file over 4 MiB.
pub fn load_reference(directory: &Path, name: &str) -> io::Result<String> {
    let relative = Path::new(name);
    if relative.components().any(|part| {
        matches!(part, Component::ParentDir | Component::RootDir | Component::Prefix(_))
    }) {
        return Err(non_local_reference());
    }
    if name.contains([':', '\0']) || !sql_file(relative) || name.ends_with(['/', '\\', '.']) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "expected a relative .sql or .pgsql file",
        ));
    }
    let root = source_directory(directory).canonicalize()?;
    let named = root.join(relative);
    let path = named.canonicalize()?;
    if !path.starts_with(&root) || !sql_file(&path) {
        return Err(non_local_reference());
    }
    let expected = fs::symlink_metadata(&path)?;
    check_file(&expected)?;
    let file = File::open(&path)?;
    confirm_target(&named, &path, &expected, &file.metadata()?)?;
    let mut text = String::new();
    let bytes = file.take(REFERENCE_LIMIT + 1).read_to_string(&mut text)?;
    if bytes as u64 > REFERENCE_LIMIT {
        return Err(ErrorKind::FileTooLarge.into());
    }
    confirm_target(&named, &path, &expected, &fs::symlink_metadata(&path)?)?;
    Ok(text)
}

fn non_local_reference() -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, "expected a local SQL file under the query directory")
}

fn confirm_target(
    named: &Path,
    path: &Path,
    expected: &Metadata,
    current: &Metadata,
) -> io::Result<()> {
    check_file(current)?;
    if named.canonicalize()? != path || !same_file(expected, current) {
        return Err(io::Error::other("SQL reference changed while reading it"));
    }
    Ok(())
}

fn same_file(expected: &Metadata, current: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if expected.dev() != current.dev() || expected.ino() != current.ino() {
            return false;
        }
    }
    expected.len() == current.len() && expected.modified().ok() == current.modified().ok()
}

fn source_directory(directory: &Path) -> &Path {
    if directory.as_os_str().is_empty() { Path::new(".") } else { directory }
}

fn sql_file(path: &Path) -> bool {
    matches!(path.extension().and_then(|ext| ext.to_str()), Some("sql" | "pgsql"))
}

fn check_file(metadata: &Metadata) -> io::Result<()> {
    if !metadata.is_file() {
        return Err(io::Error::new(ErrorKind::InvalidInput, "expected a regular SQL file"));
    }
    if metadata.len() > REFERENCE_LIMIT {
        return Err(ErrorKind::FileTooLarge.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::ErrorKind;
    use std::path::Path;

    use super::{REFERENCE_LIMIT, load_reference, source_directory};

    fn assert_invalid(directory: &Path, name: &str, expected: &str) {
        let error = load_reference(directory, name).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{name:?}");
        assert_eq!(error.to_string(), expected, "{name:?}");
    }

    #[test]
    fn reads_only_local_sql_files_within_the_limit() {
        let root = std::env::temp_dir().join(format!("sqlws-references-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let directory = root.join("queries");
        let nested = directory.join("saved");
        fs::create_dir_all(&nested).unwrap();
        for name in ["prior.sql", "saved/Before.pgsql"] {
            fs::write(directory.join(name), "SELECT 1").unwrap();
            assert_eq!(load_reference(&directory, name).unwrap(), "SELECT 1");
        }
        assert_eq!(load_reference(&directory, "./prior.sql").unwrap(), "SELECT 1");
        fs::write(root.join("outside.sql"), "SELECT 2").unwrap();
        fs::write(directory.join("notes.txt"), "SELECT 3").unwrap();
        fs::create_dir(directory.join("folder.sql")).unwrap();
        let absolute = directory.join("prior.sql");
        let non_local = "expected a local SQL file under the query directory";
        let invalid_name = "expected a relative .sql or .pgsql file";
        for (name, expected) in [
            ("../outside.sql", non_local),
            ("saved/../prior.sql", non_local),
            ("../notes.txt", non_local),
            (absolute.to_str().unwrap(), non_local),
            #[cfg(windows)]
            (r"C:prior.sql", non_local),
            #[cfg(windows)]
            (r"\prior.sql", non_local),
            #[cfg(windows)]
            (r"\\server\share\prior.sql", non_local),
            ("", invalid_name),
            ("notes.txt", invalid_name),
            ("bad:name.sql", invalid_name),
            ("bad\0name.sql", invalid_name),
            ("prior.sql/", invalid_name),
            ("prior.sql\\", invalid_name),
            ("prior.sql/.", invalid_name),
            ("prior.sql.", invalid_name),
        ] {
            assert_invalid(&directory, name, expected);
        }
        assert_invalid(&directory, "folder.sql", "expected a regular SQL file");
        let error = |name| load_reference(&directory, name).unwrap_err().kind();
        assert_eq!(error("missing.sql"), ErrorKind::NotFound);
        fs::write(nested.join("bad.sql"), [0xff]).unwrap();
        assert_eq!(error("saved/bad.sql"), ErrorKind::InvalidData);
        let large = fs::File::create(nested.join("large.sql")).unwrap();
        large.set_len(REFERENCE_LIMIT + 1).unwrap();
        drop(large);
        assert_eq!(error("saved/large.sql"), ErrorKind::FileTooLarge);
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            symlink(root.join("outside.sql"), directory.join("link.sql")).unwrap();
            symlink(&root, directory.join("escape")).unwrap();
            symlink(directory.join("notes.txt"), directory.join("notes.sql")).unwrap();
            for name in ["link.sql", "escape/outside.sql", "notes.sql"] {
                assert_invalid(&directory, name, non_local);
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rejects_a_different_open_file_and_a_redirected_path() {
        let root = std::env::temp_dir().join(format!("sqlws-targets-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let a = root.join("a.sql");
        let b = root.join("b.sql");
        fs::write(&a, "SELECT 1").unwrap();
        fs::write(&b, "SELECT 2").unwrap();
        let path = a.canonicalize().unwrap();
        let expected = fs::metadata(&path).unwrap();
        let other = fs::File::open(&b).unwrap().metadata().unwrap();
        super::confirm_target(&a, &path, &expected, &expected).unwrap();
        assert!(super::confirm_target(&a, &path, &expected, &other).is_err());
        assert!(super::confirm_target(&b, &path, &expected, &expected).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_bare_query_filename_uses_the_current_directory() {
        let directory = Path::new("query.sql").parent().unwrap();
        assert_eq!(source_directory(directory), Path::new("."));
    }
}
