use crate::{
    android_publish::{self, Entry, Journal, Row},
    download_history::{History, SavedDownload},
    local_audio::Descriptor,
    storage,
};
use rusqlite::{params, OptionalExtension};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    os::fd::FromRawFd,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};
use tauri::{
    plugin::{Builder, PluginHandle, TauriPlugin},
    Manager, Wry,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Locator {
    MediaStore { uri: String, birth: String },
    Saf { uri: String },
}

impl Locator {
    pub(crate) fn encode(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|_| "invalid_input".into())
    }
    pub(crate) fn decode(value: &str) -> Option<Self> {
        let location: Self = serde_json::from_str(value).ok()?;
        location.uri().starts_with("content://").then_some(location)
    }
    fn uri(&self) -> &str {
        match self {
            Self::MediaStore { uri, .. } | Self::Saf { uri } => uri,
        }
    }
    fn file_id(&self) -> String {
        let encoded = self.encode().unwrap_or_default();
        format!("android:{:x}", Sha256::digest(encoded))
    }
}

pub(crate) fn plugin() -> TauriPlugin<Wry> {
    Builder::new("music-storage")
        .setup(|app, api| {
            app.manage(api.register_android_plugin("com.musiccore.android", "MusicStorage")?);
            Ok(())
        })
        .build()
}

#[derive(Clone)]
pub(crate) struct AndroidStorage {
    handle: PluginHandle<Wry>,
    root: PathBuf,
    journal: Journal,
    sdk: Arc<OnceLock<u32>>,
    pub(crate) files: Arc<Mutex<()>>,
}

#[derive(Deserialize)]
struct Media {
    uri: String,
    name: String,
    size: u64,
    pending: bool,
    birth: String,
}

#[derive(Deserialize)]
struct Lookup {
    media: Option<Media>,
}

#[derive(Deserialize)]
struct Open {
    fd: i32,
    offset: u64,
    length: u64,
    name: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Chosen {
    uri: String,
    media_uri: Option<String>,
    new_grant: bool,
}

#[derive(Deserialize)]
struct Selection {
    items: Vec<Chosen>,
    denied: u32,
}

pub(crate) struct Sound {
    pub(crate) descriptor: Descriptor,
    pub(crate) representation: Value,
    pub(crate) mime: &'static str,
    name: String,
    key: String,
}

fn detach(fd: i32) -> Result<fs::File, String> {
    if fd < 0 {
        return Err("file_io_error".into());
    }
    // Kotlin 的 detachFd 已转移所有权，此后只由 Rust 关闭。
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}

impl AndroidStorage {
    pub(crate) fn new(handle: PluginHandle<Wry>, root: PathBuf) -> Self {
        Self {
            handle,
            journal: Journal::new(root.join("publish")),
            root,
            sdk: Arc::new(OnceLock::new()),
            files: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) fn temp_dir(&self) -> PathBuf {
        self.root.join("temp")
    }

    fn call<T: DeserializeOwned>(&self, command: &str, payload: Value) -> Result<T, String> {
        self.handle
            .run_mobile_plugin(command, payload)
            .map_err(|error| {
                eprintln!("Android 音频存储 {command}: {error}");
                if error.to_string().contains("saved_file_missing") {
                    "saved_file_missing".into()
                } else {
                    "file_io_error".into()
                }
            })
    }

    pub(crate) fn public_downloads(&self) -> bool {
        #[derive(Deserialize)]
        struct Sdk {
            sdk: u32,
        }
        *self.sdk.get_or_init(|| {
            self.call::<Sdk>("sdk", json!({}))
                .map_or(0, |value| value.sdk)
        }) >= 29
    }

    fn lookup(&self, uri: &str, birth: Option<&str>) -> Result<Option<Media>, String> {
        self.call::<Lookup>("lookup", json!({"uri":uri,"birth":birth}))
            .map(|value| value.media)
    }

    fn inspect(&self, location: &Locator, known_media: bool) -> Result<Sound, String> {
        if let Locator::MediaStore { uri, birth } = location {
            if !known_media
                && self
                    .lookup(uri, Some(birth))?
                    .is_none_or(|media| media.pending)
            {
                return Err("saved_file_missing".into());
            }
        }
        let Open {
            fd,
            offset,
            length,
            name,
        } = self.call(
            "open",
            json!({"uri":location.uri(),"saf":matches!(location, Locator::Saf { .. })}),
        )?;
        let descriptor = Descriptor::new(detach(fd)?, offset, length, location.file_id())?;
        let want = length.min(crate::download_media::PREFIX_BYTES as u64) as usize;
        let mut bytes = vec![0; want];
        let mut filled = 0;
        while filled < want {
            let count = descriptor
                .read_at(filled as u64, &mut bytes[filled..])
                .map_err(|_| "file_io_error")?;
            if count == 0 {
                return Err("source_verification_failed".into());
            }
            filled += count;
        }
        let representation = crate::download_media::prefix(bytes, Some(length))?;
        let mime = match representation["extension"].as_str() {
            Some("mp3") => "audio/mpeg",
            Some("m4a") => "audio/mp4",
            Some("flac") => "audio/flac",
            _ => return Err("source_verification_failed".into()),
        };
        let key = format!(
            "{}:{}:{}",
            descriptor.key,
            length,
            descriptor.modified_nanos()
        );
        Ok(Sound {
            descriptor,
            representation,
            mime,
            name: name.unwrap_or_else(|| "本地音频".into()),
            key,
        })
    }

    pub(crate) fn open_download(&self, row: &SavedDownload) -> Result<Sound, String> {
        let location = row.location.as_ref().ok_or("saved_file_missing")?;
        let sound = self.inspect(location, false)?;
        if row.storage_key != sound.key
            || row.size_bytes != sound.descriptor.size
            || sound.representation["extension"].as_str() != Some(&row.format)
        {
            return Err("saved_file_missing".into());
        }
        Ok(sound)
    }

    fn index(&self, history: &mut History, entry: &Entry, uri: &str) -> Result<(), String> {
        let birth = entry.birth.as_deref().ok_or("file_io_error")?;
        let media = self
            .lookup(uri, Some(birth))?
            .filter(|media| !media.pending)
            .ok_or("saved_file_missing")?;
        let location = Locator::MediaStore {
            uri: uri.into(),
            birth: birth.into(),
        };
        let audio = self.inspect(&location, true)?;
        if audio.descriptor.size != entry.record.size
            || media.size != entry.record.size
            || audio.representation["extension"].as_str() != Some(&entry.record.format)
        {
            return Err("source_verification_failed".into());
        }
        history.add_android(entry, &location, &audio.key)
    }

    fn pending_payload(entry: &Entry, uri: Option<&str>, birth: Option<&str>) -> Value {
        json!({"uri":uri,"birth":birth,"id":entry.id,"format":entry.record.format})
    }

    pub(crate) fn recover(&self, history: &mut History) -> Result<(), String> {
        if self.public_downloads() {
            for entry in self.journal.entries()? {
                let result = android_publish::recover(
                    &self.journal,
                    &entry,
                    |uri| {
                        let reply: Lookup = self.call(
                            "lookup",
                            Self::pending_payload(&entry, uri, entry.birth.as_deref()),
                        )?;
                        Ok(match reply.media {
                            None => Row::Missing,
                            Some(media) if media.pending => Row::Pending(media.uri),
                            Some(media) if entry.birth.as_deref() == Some(&media.birth) => {
                                Row::Published(media.uri)
                            }
                            _ => Row::Missing,
                        })
                    },
                    |uri| {
                        let media = self
                            .lookup(uri, entry.birth.as_deref())?
                            .ok_or("saved_file_missing")?;
                        let mut args = Self::pending_payload(&entry, Some(uri), Some(&media.birth));
                        args["pending"] = json!(true);
                        self.call::<Value>("deleteOwned", args).map(|_| ())
                    },
                    |entry, uri| self.index(history, entry, uri),
                );
                if let Err(error) = result {
                    eprintln!("恢复下载 {} 失败: {error}", entry.id);
                }
            }
        }
        let temp = self.temp_dir();
        fs::create_dir_all(&temp).map_err(|_| "file_io_error")?;
        for item in fs::read_dir(temp).map_err(|_| "file_io_error")? {
            let item = item.map_err(|_| "file_io_error")?;
            let name = item.file_name();
            let own_part = name
                .to_str()
                .and_then(|name| name.strip_prefix(".music-core-"))
                .and_then(|name| name.strip_suffix(".part"))
                .is_some_and(|id| {
                    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
                });
            if own_part {
                fs::remove_file(item.path()).map_err(|_| "file_io_error")?;
            }
        }
        Ok(())
    }

    pub(crate) fn publish(
        &self,
        mut entry: Entry,
        part: &Path,
        name: &str,
        cancel: &CancellationToken,
        ready_to_publish: impl FnOnce() -> Result<(), String>,
        index: impl FnOnce(&Entry, &str) -> Result<(), String>,
    ) -> Result<String, String> {
        self.journal.save(&entry)?;
        let media: Media = self.call("begin", Self::pending_payload(&entry, None, None))?;
        entry.uri = Some(media.uri.clone());
        entry.birth = Some(media.birth.clone());
        let args = Self::pending_payload(&entry, Some(&media.uri), Some(&media.birth));
        let staged = (|| {
            self.journal.save(&entry)?;
            #[derive(Deserialize)]
            struct WriteFd {
                fd: i32,
            }
            let WriteFd { fd } = self.call("write", args.clone())?;
            let mut target = detach(fd)?;
            let mut source = fs::File::open(part).map_err(|_| "file_io_error")?;
            let mut buffer = vec![0; 65536];
            loop {
                if cancel.is_cancelled() {
                    return Err("cancelled".into());
                }
                let count = source.read(&mut buffer).map_err(|_| "file_io_error")?;
                if count == 0 {
                    break;
                }
                target
                    .write_all(&buffer[..count])
                    .map_err(|_| "file_io_error")?;
            }
            target.sync_all().map_err(|_| "file_io_error")?;
            ready_to_publish()
        })();
        if let Err(error) = staged {
            let mut args = args;
            args["pending"] = json!(true);
            if self.call::<Value>("deleteOwned", args).is_ok() {
                let _ = self.journal.finish(&entry);
            }
            return Err(error);
        }
        let mut args = args;
        args["name"] = json!(name);
        args["size"] = json!(entry.record.size);
        // 调用失败时发布状态可能不确定，留给日志恢复检查。
        let finished: Media = self.call("publish", args)?;
        index(&entry, &finished.uri)?;
        if let Err(error) = self.journal.finish(&entry) {
            eprintln!("已登记下载 {} 的发布日志待清理: {error}", entry.id);
        }
        Ok(finished.name)
    }

    pub(crate) fn record(
        &self,
        history: &mut History,
        entry: &Entry,
        uri: &str,
    ) -> Result<(), String> {
        self.index(history, entry, uri)
    }

    pub(crate) async fn choose(&self) -> Result<(Vec<Chosen>, u32), String> {
        let selection: Selection = self
            .handle
            .run_mobile_plugin_async("choose", json!({}))
            .await
            .map_err(|_| "file_io_error")?;
        Ok((selection.items, selection.denied))
    }

    fn release_if_unused(&self, history: &History, location: &Locator) -> Result<(), String> {
        let Locator::Saf { uri } = location else {
            return Ok(());
        };
        let path = location.encode()?;
        let exists = history
            .db
            .lock()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM local_files WHERE path=?1)",
                [&path],
                |row| row.get::<_, bool>(0),
            )
            .map_err(|_| "local_library_unavailable")?;
        if !exists {
            self.call::<Value>("release", json!({"uri":uri}))?;
        }
        Ok(())
    }

    pub(crate) fn import(
        &self,
        history: &mut History,
        selected: Vec<Chosen>,
    ) -> Result<usize, String> {
        let mut rejected = 0;
        for selected in selected {
            let equivalent = selected
                .media_uri
                .as_deref()
                .and_then(|uri| self.lookup(uri, None).ok().flatten())
                .filter(|media| !media.pending)
                .map(|media| Locator::MediaStore {
                    uri: media.uri,
                    birth: media.birth,
                });
            let location = Locator::Saf { uri: selected.uri };
            let add = (|| {
                if let Some(equivalent) = equivalent {
                    let path = equivalent.encode()?;
                    let existing = history.db.lock().query_row(
                        "SELECT EXISTS(SELECT 1 FROM local_files WHERE path=?1 AND file_id IN (SELECT file_id FROM downloads))",
                        [path], |row| row.get::<_, bool>(0),
                    ).map_err(|_| "local_library_unavailable")?;
                    if existing {
                        // 系统确认等价，保留已有下载及其权限。仅回收这次多取的授权。
                        if selected.new_grant {
                            self.release_if_unused(history, &location)?;
                        }
                        return Ok(());
                    }
                }
                let sound = self.inspect(&location, false)?;
                let path = location.encode()?;
                history.transact(|tx| {
                    let file_id = storage::file_id(tx, &path, &sound.key)?;
                    tx.execute(
                        "UPDATE local_files SET manual=1,stored_path_key=?1 WHERE file_id=?2",
                        params![sound.key, file_id],
                    )?;
                    Ok(())
                })
            })();
            if add.is_err() {
                rejected += 1;
                if selected.new_grant {
                    let _ = self.release_if_unused(history, &location);
                }
            }
        }
        Ok(rejected)
    }

    fn by_id(&self, history: &History, id: &str) -> Result<(i64, Locator, String), String> {
        let db = history.db.lock();
        let result = db.query_row("SELECT file_id,path,stored_path_key FROM local_files WHERE substr(stored_path_key,1,?1)=?2 LIMIT 1",
            params![id.len()+1,format!("{id}:")], |row| Ok((row.get::<_, i64>(0)?, row.get::<_,String>(1)?, row.get::<_,String>(2)?)))
            .optional().map_err(|_| "local_library_unavailable")?.ok_or("saved_file_missing")?;
        Ok((
            result.0,
            Locator::decode(&result.1).ok_or("saved_file_missing")?,
            result.2,
        ))
    }

    pub(crate) fn open_library(&self, history: &History, id: &str) -> Result<Sound, String> {
        let (_, location, key) = self.by_id(history, id)?;
        let sound = self.inspect(&location, false)?;
        if sound.key != key {
            return Err("saved_file_missing".into());
        }
        Ok(sound)
    }

    pub(crate) fn remove(
        &self,
        history: &mut History,
        sessions: &crate::sessions::Sessions,
        id: &str,
        delete_file: bool,
    ) -> Result<(), String> {
        let (row, location, key) = self.by_id(history, id)?;
        if delete_file {
            let Locator::MediaStore { uri, birth } = &location else {
                return Err("capability_unsupported".into());
            };
            let sound = self.inspect(&location, false)?;
            if sound.key != key {
                return Err("saved_file_missing".into());
            }
            drop(sound);
            sessions.close_android_file(id);
            let _: Value = self.call(
                "deleteOwned",
                json!({"uri":uri,"birth":birth,"pending":false}),
            )?;
        }
        history.transact(|tx| {
            tx.execute("DELETE FROM downloads WHERE file_id=?1", [row])?;
            tx.execute("UPDATE local_files SET manual=0 WHERE file_id=?1", [row])?;
            storage::prune_files(tx)
        })?;
        if let Err(error) = self.release_if_unused(history, &location) {
            eprintln!("释放 SAF 授权失败: {error}");
        }
        Ok(())
    }

    pub(crate) fn library(&self, history: &History) -> Result<Value, String> {
        let records = history.list()?;
        let manual = {
            let db = history.db.lock();
            let mut query = db.prepare_cached("SELECT path,stored_path_key FROM local_files WHERE manual=1 ORDER BY file_id DESC")
                .map_err(|_| "local_library_unavailable")?;
            let rows = query
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|_| "local_library_unavailable")?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .map_err(|_| "local_library_unavailable")?
        };
        let mut downloads = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for row in records {
            let Some(location) = &row.location else {
                continue;
            };
            let id = location.file_id();
            if !seen.insert(id.clone()) {
                continue;
            }
            let sound = self.open_download(&row).ok();
            downloads.push(json!({"id":id,"title":row.title,"artist":row.artist,"format":row.format,
                "filename":sound.as_ref().map(|sound| &sound.name),
                "durationSeconds":sound.as_ref().and_then(|sound| sound.representation["durationSeconds"].as_f64()),
                "sizeBytes":row.size_bytes,"available":sound.is_some(),"savedAt":row.saved_at,"actualMedia":sound.as_ref().map(|s| &s.representation),
                "downloaded":true,"manual":false,"canDelete":sound.is_some(),"directories":[]}));
        }
        let mut songs = downloads.clone();
        for (path, key) in manual {
            let Some(location) = Locator::decode(&path) else {
                continue;
            };
            let id = location.file_id();
            if !seen.insert(id.clone()) {
                continue;
            }
            let current = self.inspect(&location, false).ok();
            let sound = current.as_ref().filter(|sound| sound.key == key);
            songs.push(json!({"id":id,"title":current.as_ref().map_or("已失效的导入文件", |s| s.name.as_str()),"artist":"",
                "format":sound.and_then(|s| s.representation["extension"].as_str()).unwrap_or(""),"sizeBytes":sound.map(|s| s.descriptor.size),
                "durationSeconds":sound.and_then(|s| s.representation["durationSeconds"].as_f64()),
                "available":sound.is_some(),"downloaded":false,"manual":true,"canDelete":false,"directories":[]}));
        }
        Ok(json!({"songs":songs,"downloads":downloads,"directories":[]}))
    }
}
