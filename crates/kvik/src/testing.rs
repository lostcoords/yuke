//! The test folders of the unit tests.

/// A new empty folder for the test `name`, below the temporary folder. A second call removes the old contents.
///
/// # Panics
///
/// Panics when the folder cannot be removed, made, or canonicalized.
pub(crate) fn folder(name: &str) -> std::path::PathBuf {
    let folder = std::env::temp_dir()
        .join(format!("kvik-tests-{}", std::process::id()))
        .join(name);
    match std::fs::remove_dir_all(&folder) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        result => result.unwrap_or_else(|error| panic!("cannot remove test folder {}: {error}", folder.display())),
    }
    std::fs::create_dir_all(&folder)
        .unwrap_or_else(|error| panic!("cannot create test folder {}: {error}", folder.display()));
    // On macOS, the temporary folder is a symbolic link. A command reports the canonical path of its working folder.
    folder
        .canonicalize()
        .unwrap_or_else(|error| panic!("cannot canonicalize test folder {}: {error}", folder.display()))
}
