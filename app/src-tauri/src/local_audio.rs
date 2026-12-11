use std::path::PathBuf;

#[derive(Clone)]
pub(crate) enum LocalAudio {
    Path(PathBuf),
    #[cfg(target_os = "android")]
    Android(Descriptor),
}

#[cfg(target_os = "android")]
#[derive(Clone)]
pub(crate) struct Descriptor {
    file: std::sync::Arc<std::fs::File>,
    offset: u64,
    pub(crate) size: u64,
    pub(crate) key: String,
}

#[cfg(target_os = "android")]
impl Descriptor {
    pub(crate) fn new(
        mut file: std::fs::File,
        offset: u64,
        size: u64,
        key: String,
    ) -> Result<Self, String> {
        use std::io::{Seek, SeekFrom};
        let end = file
            .seek(SeekFrom::End(0))
            .map_err(|_| "local_media_not_seekable")?;
        if size == 0 || offset.checked_add(size).is_none_or(|limit| limit > end) {
            return Err("local_media_not_seekable".into());
        }
        Ok(Self {
            file: std::sync::Arc::new(file),
            offset,
            size,
            key,
        })
    }

    pub(crate) fn modified_nanos(&self) -> u128 {
        self.file
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |modified| modified.as_nanos())
    }

    pub(crate) fn read_at(&self, start: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        use std::os::unix::fs::FileExt;
        let len = (self.size.saturating_sub(start) as usize).min(buf.len());
        if len == 0 {
            return Ok(0);
        }
        self.file.read_at(&mut buf[..len], self.offset + start)
    }
}
