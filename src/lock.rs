//! Only one copy of the app at a time: each rewrites the settings and playset files from memory, so two
//! open copies would undo each other's changes.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;

/// Locks the app data folder until the returned file is dropped. `None` if another copy has it.
pub fn take(app_data: &Path) -> io::Result<Option<File>> {
    std::fs::create_dir_all(app_data)?;
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(app_data.join("app.lock"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
}
