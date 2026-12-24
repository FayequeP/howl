//! The file a save left behind, as the file itself shows, and when Howl may count it.

use std::{
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;

/// How long a file must stay as it is before its save is judged, and how long that is
/// waited for.
const WRITE_SETTLES: Duration = Duration::from_millis(250);
const WRITE_WAIT: Duration = Duration::from_secs(2);
/// How often a wait looks at the stop signal.
const STOP_CHECK: Duration = Duration::from_millis(25);

/// What a file was when it was last looked at: its identity, its time and its size.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct FileStamp(u64, u64, u64);

impl FileStamp {
    fn is_empty(self) -> bool {
        self.2 == 0
    }
}

/// The file at `path` as it is now, `None` when there is none, and an error when it cannot
/// be read.
pub(crate) fn file_stamp(path: &Path) -> std::io::Result<Option<FileStamp>> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(stamp(&metadata))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
        Ok(_) => Err(std::io::ErrorKind::InvalidInput.into()),
    }
}

#[cfg(windows)]
fn stamp(metadata: &fs::Metadata) -> FileStamp {
    FileStamp(
        metadata.creation_time(),
        metadata.last_write_time(),
        metadata.file_size(),
    )
}

#[cfg(unix)]
fn stamp(metadata: &fs::Metadata) -> FileStamp {
    let nanos = i128::from(metadata.mtime()) * 1_000_000_000 + i128::from(metadata.mtime_nsec());
    FileStamp(
        metadata.ino(),
        u64::try_from(nanos).unwrap_or_default(),
        metadata.len(),
    )
}

/// A file a Save As left new or changed since the click, and what it was before.
pub(crate) struct SavedFile {
    path: PathBuf,
    before: Option<FileStamp>,
    after: FileStamp,
}

impl SavedFile {
    pub(crate) fn new(path: PathBuf, before: Option<FileStamp>, after: FileStamp) -> Self {
        Self {
            path,
            before,
            after,
        }
    }

    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// The path, once the file has stopped changing for a moment, is still different from
    /// what it was before the click, and has something in it. None when it was restored,
    /// stays empty, never settles, or `stopped` became true.
    pub(crate) fn proven(self, stopped: &dyn Fn() -> bool) -> Option<PathBuf> {
        let path = self.path;
        let after = write_settles(self.after, || file_stamp(&path).ok().flatten(), stopped)?;
        (!after.is_empty() && self.before.as_ref() != Some(&after) && !stopped()).then_some(path)
    }
}

/// Whether a file last seen as `stamp` is there and stops changing in time, as `look` reads
/// it, and what it was then. None when it never settles, disappears, or `stopped` became
/// true. An app creates the file before it fills it.
fn write_settles<T: PartialEq>(
    mut stamp: T,
    mut look: impl FnMut() -> Option<T>,
    stopped: &dyn Fn() -> bool,
) -> Option<T> {
    let started = Instant::now();
    while started.elapsed() < WRITE_WAIT {
        if !wait(WRITE_SETTLES, stopped) || stopped() {
            return None;
        }
        match look() {
            Some(now) if now == stamp => return (!stopped()).then_some(now),
            Some(now) => stamp = now,
            None => return None,
        }
    }
    None
}

/// Sleeps for `time`, or until `stopped` is true.
fn wait(time: Duration, stopped: &dyn Fn() -> bool) -> bool {
    let started = Instant::now();
    while started.elapsed() < time {
        if stopped() {
            return false;
        }
        let left = time.saturating_sub(started.elapsed());
        thread::sleep(left.min(STOP_CHECK));
    }
    !stopped()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    };

    fn folder(name: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let folder = std::env::temp_dir().join(format!(
            "howlpc-file-save-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn a_file_counts_once_it_stops_changing() {
        let settles = |looks: &[Option<u32>]| {
            let mut looks = looks.iter().copied();
            write_settles(0, || looks.next().expect("it is not read again"), &|| false)
        };
        assert_eq!(settles(&[Some(0)]), Some(0));
        assert_eq!(settles(&[Some(40), Some(80), Some(80)]), Some(80));
        assert_eq!(settles(&[Some(40), None]), None, "the file is gone again");
        let mut size: u32 = 0;
        assert_eq!(
            write_settles(
                0,
                || {
                    size += 1;
                    Some(size)
                },
                &|| false
            ),
            None
        );
    }

    #[test]
    fn a_file_restored_to_its_state_before_the_click_is_not_a_save() {
        let folder = folder("restored");
        let path = folder.join("budget.txt");
        fs::write(&path, "old").unwrap();
        let before = file_stamp(&path).unwrap();
        let backup = folder.join("budget.bak");
        fs::rename(&path, &backup).unwrap();
        fs::write(&path, "new words").unwrap();
        let after = file_stamp(&path).unwrap().unwrap();
        let (restore_path, restore_backup) = (path.clone(), backup);
        let restorer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            let _ = fs::remove_file(&restore_path);
            fs::rename(&restore_backup, &restore_path).unwrap();
        });
        let saved = SavedFile::new(path.clone(), before, after);
        let proven = saved.proven(&|| false);
        restorer.join().unwrap();
        assert_eq!(proven, None);
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");

        let other = folder.join("recipe.txt");
        let before = file_stamp(&other).unwrap();
        fs::write(&other, "new words").unwrap();
        let after = file_stamp(&other).unwrap().unwrap();
        let saved = SavedFile::new(other.clone(), before, after);
        assert_eq!(saved.proven(&|| false), Some(other));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn an_empty_file_is_not_a_save() {
        let folder = folder("empty");
        let path = folder.join("empty.txt");
        fs::write(&path, "").unwrap();
        let after = file_stamp(&path).unwrap().unwrap();
        assert!(after.is_empty());
        let empty = SavedFile::new(path.clone(), None, after);
        assert_eq!(
            empty.proven(&|| false),
            None,
            "an empty file proves nothing"
        );

        fs::write(&path, "final words").unwrap();
        let after = file_stamp(&path).unwrap().unwrap();
        assert!(!after.is_empty());
        let written = SavedFile::new(path.clone(), None, after);
        assert_eq!(written.proven(&|| false), Some(path));
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn stop_ends_the_file_check_without_proof() {
        let stop = Arc::new(AtomicBool::new(false));
        let presser = {
            let stop = stop.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(40));
                stop.store(true, Ordering::SeqCst);
            })
        };
        let started = Instant::now();
        let mut size: u32 = 0;
        let gone = write_settles(
            0,
            || {
                size += 1;
                Some(size)
            },
            &|| stop.load(Ordering::SeqCst),
        );
        let elapsed = started.elapsed();
        presser.join().unwrap();
        assert_eq!(gone, None);
        assert!(
            elapsed < Duration::from_millis(1_500),
            "the wait ended {elapsed:?} after Stop"
        );

        let folder = folder("stop");
        let path = folder.join("settled.txt");
        fs::write(&path, "settled words").unwrap();
        let after = file_stamp(&path).unwrap().unwrap();
        let saved = SavedFile::new(path, None, after);
        assert_eq!(
            saved.proven(&|| true),
            None,
            "no proof once Stop is pressed"
        );
        fs::remove_dir_all(&folder).unwrap();
    }
}
