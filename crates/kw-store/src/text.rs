//! A small text file that somebody else edits as well.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use kw_app::ports::SettingsFile;

/// No settings are this large, and it is read every few seconds.
const LARGEST: u64 = 1 << 20;
const READ_ONLY: &str = "it is read-only";

pub struct TextFile {
    path: PathBuf,
}

impl TextFile {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn replace(&self, before: Option<&str>, new: &str) -> Result<(), String> {
        let failed = |e: std::io::Error| e.to_string();
        // It may be a link into a repository with the user's configuration.
        let target = match std::fs::canonicalize(&self.path) {
            Ok(target) => target,
            Err(e) if e.kind() == ErrorKind::NotFound && self.path.symlink_metadata().is_err() => self.path.clone(),
            Err(e) => return Err(failed(e)),
        };
        let folder = target.parent().ok_or("it has no folder")?;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder).map_err(failed)?;
        let mode = std::fs::metadata(&target).map_or(0o600, |meta| meta.permissions().mode() & 0o777);
        if mode & 0o200 == 0 {
            return Err(READ_ONLY.into());
        }
        // Only one daemon runs for a folder, and it changes one file at a time.
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        let temporary = target.with_file_name(format!(".{name}.killerwhale-new"));
        // Left behind by one that died.
        let _ = std::fs::remove_file(&temporary);
        let write = || {
            let mut file = std::fs::File::options().write(true).create_new(true).mode(mode).open(&temporary)?;
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
            file.write_all(new.as_bytes())?;
            file.sync_all()
        };
        let result = write().map_err(failed).and_then(|()| {
            if self.read()?.as_deref() != before {
                return Err("somebody else has just changed it".into());
            }
            std::fs::rename(&temporary, &target).map_err(failed)
        });
        // What matters is that it was not put in place.
        result.inspect_err(|_| drop(std::fs::remove_file(&temporary)))
    }
}

impl SettingsFile for TextFile {
    fn path(&self) -> &Path {
        &self.path
    }

    fn read(&self) -> Result<Option<String>, String> {
        // A pipe would never end, and nobody writes settings into one.
        match std::fs::metadata(&self.path) {
            Ok(meta) if !meta.is_file() => return Err("it is not a file".into()),
            Err(e) if e.kind() == ErrorKind::NotFound && self.path.symlink_metadata().is_err() => return Ok(None),
            Err(e) => return Err(e.to_string()),
            Ok(_) => {}
        }
        let file = std::fs::File::open(&self.path).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(LARGEST + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > LARGEST {
            return Err("it is larger than 1 MB".into());
        }
        let text = String::from_utf8(bytes).map_err(|_| "it is not text in UTF-8".to_owned())?;
        Ok(Some(text))
    }

    fn write(&self, before: Option<&str>, new: Option<&str>) -> Result<(), String> {
        // A link was made by the user, who wants the file behind it to stay.
        let is_link = self.path.symlink_metadata().is_ok_and(|meta| meta.is_symlink());
        match new {
            None if !is_link => {
                if self.read()?.as_deref() != before {
                    return Err("somebody else has just changed it".into());
                }
                if before.is_none() {
                    return Ok(());
                }
                let mode = std::fs::metadata(&self.path).map_err(|e| e.to_string())?.permissions().mode();
                if mode & 0o200 == 0 {
                    return Err(READ_ONLY.into());
                }
                std::fs::remove_file(&self.path).map_err(|e| e.to_string())
            }
            new => self.replace(before, new.unwrap_or_default()),
        }
    }
}
