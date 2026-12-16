//! Moves user data saved under the app's former name, Zipline, to Howl's names.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Folder under %LOCALAPPDATA% that holds settings, the voice model, saved tasks and logs.
pub const DATA_DIR: &str = "HowlPC";
/// The same folder before the app was renamed from Zipline to Howl.
pub const ZIPLINE_DATA_DIR: &str = "Zipline";
/// Credential Manager prefix of sign-ins and keys saved before the rename.
pub const ZIPLINE_CREDENTIAL_PREFIX: &str = "Zipline/Brain/";
/// The CLI's default task file and audit log in the working directory before the rename.
pub const ZIPLINE_SKILLS_FILE: &str = "zipline-skills.txt";
pub const ZIPLINE_AUDIT_LOG: &str = "zipline-audit.log";

#[derive(Debug, PartialEq, Eq)]
pub enum Moved {
    /// Everything in the legacy folder is now in the new one, and the legacy folder is gone.
    All,
    /// Files that also exist in the new folder stay behind in the legacy folder; the new
    /// copies are kept.
    AllButConflicts,
    /// There is no legacy folder.
    Nothing,
}

/// Moves `legacy` into `current`: a rename when `current` does not exist yet, otherwise
/// entry by entry, never replacing anything already in `current`. Safe to repeat: a move
/// that failed part-way continues on the next call.
pub fn move_folder(legacy: &Path, current: &Path) -> io::Result<Moved> {
    if !legacy.is_dir() {
        return Ok(Moved::Nothing);
    }
    if !current.exists() {
        if let Some(parent) = current.parent() {
            fs::create_dir_all(parent)?;
        }
        if fs::rename(legacy, current).is_ok() {
            return Ok(Moved::All);
        }
    }
    merge(legacy, current)?;
    Ok(if legacy.exists() {
        Moved::AllButConflicts
    } else {
        Moved::All
    })
}

fn merge(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    let mut first_error = None;
    for entry in fs::read_dir(from)? {
        let result = entry.and_then(|entry| {
            let (source, target) = (entry.path(), to.join(entry.file_name()));
            if fs::symlink_metadata(&target).is_err() {
                fs::rename(&source, &target)
            } else if entry.file_type()?.is_dir() && target.is_dir() {
                merge(&source, &target)
            } else {
                Ok(())
            }
        });
        if let Err(error) = result {
            first_error.get_or_insert(error);
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => {
            let _ = fs::remove_dir(from);
            Ok(())
        }
    }
}

/// Renames `legacy` to `current` when only `legacy` exists.
pub fn move_file(legacy: &Path, current: &Path) -> io::Result<bool> {
    if !legacy.is_file() || fs::symlink_metadata(current).is_ok() {
        return Ok(false);
    }
    fs::rename(legacy, current).map(|()| true)
}

/// Run first by both programs, on every start until nothing is left to move: moves
/// %LOCALAPPDATA%\Zipline into %LOCALAPPDATA%\HowlPC and the Zipline/Brain/ Credential
/// Manager entries to HowlPC/Brain/. Returns what could not be moved, for the user.
pub fn from_zipline() -> Result<(), String> {
    let mut problems = Vec::new();
    if let Some(root) = local_app_data() {
        let (legacy, current) = (root.join(ZIPLINE_DATA_DIR), root.join(DATA_DIR));
        if let Err(error) = move_folder(&legacy, &current) {
            problems.push(format!(
                "Could not move everything from {} to {}: {error}",
                legacy.display(),
                current.display()
            ));
        }
    }
    if let Err(error) =
        crate::brain::CredentialStore::default().adopt_legacy_entries(ZIPLINE_CREDENTIAL_PREFIX)
    {
        problems.push(format!(
            "Could not move saved sign-ins from {ZIPLINE_CREDENTIAL_PREFIX}: {error:?}"
        ));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n"))
    }
}

fn local_app_data() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("howlpc-migrate-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let (legacy, current) = (root.join(ZIPLINE_DATA_DIR), root.join(DATA_DIR));
        (root, legacy, current)
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    #[test]
    fn the_zipline_folder_becomes_the_howl_folder_with_its_contents() {
        let (root, legacy, current) = scratch("move");
        fs::create_dir_all(legacy.join("voice")).unwrap();
        fs::write(legacy.join("skills.txt"), "zipline-skills 2\n").unwrap();
        fs::write(legacy.join("voice").join("model"), "model").unwrap();

        assert_eq!(move_folder(&legacy, &current).unwrap(), Moved::All);
        assert!(!legacy.exists());
        assert_eq!(read(&current.join("skills.txt")), "zipline-skills 2\n");
        assert_eq!(read(&current.join("voice").join("model")), "model");
        assert_eq!(move_folder(&legacy, &current).unwrap(), Moved::Nothing);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_existing_empty_howl_folder_still_receives_the_zipline_data() {
        let (root, legacy, current) = scratch("empty");
        fs::create_dir_all(legacy.join("voice")).unwrap();
        fs::create_dir_all(&current).unwrap();
        fs::write(legacy.join("skills.txt"), "tasks").unwrap();
        fs::write(legacy.join("voice").join("model"), "model").unwrap();

        assert_eq!(move_folder(&legacy, &current).unwrap(), Moved::All);
        assert!(!legacy.exists());
        assert_eq!(read(&current.join("skills.txt")), "tasks");
        assert_eq!(read(&current.join("voice").join("model")), "model");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn merging_never_replaces_a_howl_file_and_keeps_the_zipline_copy() {
        let (root, legacy, current) = scratch("merge");
        fs::create_dir_all(legacy.join("voice")).unwrap();
        fs::create_dir_all(current.join("voice")).unwrap();
        fs::write(legacy.join("provider"), "old").unwrap();
        fs::write(legacy.join("skills.txt"), "tasks").unwrap();
        fs::write(legacy.join("voice").join("model"), "model").unwrap();
        fs::write(current.join("provider"), "new").unwrap();
        fs::write(current.join("first-run-complete"), "v1\n").unwrap();

        assert_eq!(
            move_folder(&legacy, &current).unwrap(),
            Moved::AllButConflicts
        );
        assert_eq!(read(&current.join("provider")), "new");
        assert_eq!(read(&current.join("skills.txt")), "tasks");
        assert_eq!(read(&current.join("voice").join("model")), "model");
        assert_eq!(read(&current.join("first-run-complete")), "v1\n");
        assert_eq!(read(&legacy.join("provider")), "old");
        assert!(!legacy.join("skills.txt").exists() && !legacy.join("voice").exists());
        assert_eq!(
            move_folder(&legacy, &current).unwrap(),
            Moved::AllButConflicts
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_move_that_failed_finishes_on_a_later_start() {
        use std::os::unix::fs::PermissionsExt;
        let (root, legacy, current) = scratch("retry");
        fs::create_dir_all(legacy.join("voice")).unwrap();
        fs::write(legacy.join("skills.txt"), "tasks").unwrap();
        fs::write(legacy.join("voice").join("model"), "model").unwrap();
        let locked = fs::Permissions::from_mode(0o555);
        fs::set_permissions(&legacy, locked.clone()).unwrap();
        fs::set_permissions(legacy.join("voice"), locked).unwrap();
        fs::create_dir_all(&current).unwrap();

        let failed = move_folder(&legacy, &current);
        for dir in [legacy.join("voice"), legacy.clone()] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
        }
        if failed.is_ok() {
            // Running as root: permissions do not block the move, so nothing to retry.
            fs::remove_dir_all(root).unwrap();
            return;
        }
        assert!(legacy.join("skills.txt").exists() && !current.join("skills.txt").exists());
        fs::write(current.join("first-run-complete"), "v1\n").unwrap();

        assert_eq!(move_folder(&legacy, &current).unwrap(), Moved::All);
        assert_eq!(read(&current.join("skills.txt")), "tasks");
        assert_eq!(read(&current.join("voice").join("model")), "model");
        assert!(!legacy.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nothing_moves_without_a_zipline_folder() {
        let (root, legacy, current) = scratch("none");
        assert_eq!(move_folder(&legacy, &current).unwrap(), Moved::Nothing);
        assert!(!current.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_file_moves_only_when_the_new_name_is_free() {
        let (root, ..) = scratch("file");
        let (legacy, current) = (
            root.join(ZIPLINE_SKILLS_FILE),
            root.join("howlpc-skills.txt"),
        );
        assert!(!move_file(&legacy, &current).unwrap());
        fs::write(&legacy, "old").unwrap();
        assert!(move_file(&legacy, &current).unwrap());
        assert_eq!(read(&current), "old");
        fs::write(&legacy, "older").unwrap();
        assert!(!move_file(&legacy, &current).unwrap());
        assert_eq!(
            (read(&current), read(&legacy)),
            ("old".into(), "older".into())
        );
        fs::remove_dir_all(root).unwrap();
    }
}
