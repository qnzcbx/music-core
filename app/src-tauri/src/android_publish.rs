//! App 私有的发布日志。记录 ID 同时用于待发布标记和 SQLite 幂等写入。
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    pub(crate) identity: serde_json::Value,
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) format: String,
    pub(crate) size: u64,
    pub(crate) saved_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub(crate) id: String,
    pub(crate) uri: Option<String>,
    pub(crate) birth: Option<String>,
    pub(crate) record: Record,
}

#[derive(Clone, Debug)]
pub(crate) enum Row {
    Missing,
    Pending(String),
    Published(String),
}

#[derive(Clone)]
pub(crate) struct Journal(PathBuf);

impl Journal {
    pub(crate) fn new(directory: PathBuf) -> Self {
        Self(directory)
    }

    fn path(&self, id: &str) -> Result<PathBuf, String> {
        if id.len() != 32 || !id.bytes().all(|ch| ch.is_ascii_hexdigit()) {
            return Err("invalid_input".into());
        }
        Ok(self.0.join(format!("{id}.json")))
    }

    pub(crate) fn save(&self, entry: &Entry) -> Result<(), String> {
        let path = self.path(&entry.id)?;
        let write = || -> std::io::Result<()> {
            fs::create_dir_all(&self.0)?;
            let mut file = tempfile::NamedTempFile::new_in(&self.0)?;
            serde_json::to_writer(&mut file, entry)?;
            file.flush()?;
            file.as_file().sync_all()?;
            file.persist(path).map_err(|error| error.error)?;
            self.sync_directory()
        };
        write().map_err(|_| "file_io_error".into())
    }

    fn sync_directory(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        fs::File::open(&self.0)?.sync_all()?;
        Ok(())
    }

    pub(crate) fn entries(&self) -> Result<Vec<Entry>, String> {
        let directory = match fs::read_dir(&self.0) {
            Ok(directory) => directory,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(_) => return Err("file_io_error".into()),
        };
        let mut records = Vec::new();
        for file in directory {
            let path = file.map_err(|_| "file_io_error")?.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            let file = fs::File::open(&path).map_err(|_| "file_io_error")?;
            let entry: Entry = serde_json::from_reader(file).map_err(|_| "file_io_error")?;
            if self.path(&entry.id)? != path {
                return Err("file_io_error".into());
            }
            records.push(entry);
        }
        Ok(records)
    }

    pub(crate) fn finish(&self, entry: &Entry) -> Result<(), String> {
        match fs::remove_file(self.path(&entry.id)?) {
            Ok(()) => self.sync_directory().map_err(|_| "file_io_error".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("file_io_error".into()),
        }
    }
}

pub(crate) fn recover(
    journal: &Journal,
    entry: &Entry,
    locate: impl FnOnce(Option<&str>) -> Result<Row, String>,
    discard_pending: impl FnOnce(&str) -> Result<(), String>,
    index_published: impl FnOnce(&Entry, &str) -> Result<(), String>,
) -> Result<(), String> {
    match locate(entry.uri.as_deref())? {
        Row::Pending(uri) => discard_pending(&uri)?,
        Row::Published(uri) => index_published(entry, &uri)?,
        Row::Missing => {}
    }
    journal.finish(entry)
}

#[cfg(test)]
#[path = "android_publish_tests.rs"]
mod tests;
