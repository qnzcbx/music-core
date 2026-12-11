#[cfg(any(windows, target_os = "android"))]
use crate::downloads::Naming;
use crate::{covers, fallback, lyrics, media_cache, provider, sessions, CoreState};
#[cfg(windows)]
use crate::{delete_plan, downloads::DirectoryAction, local_library};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(
    tag = "op",
    content = "payload",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Operation {
    ProvidersList,
    SearchPage(Search),
    LyricsGet(Identity),
    PaletteRelay(Palette),
    CachedCover(CachedCover),
    QueueCovers(QueueCovers),
    CacheSettings,
    CacheOpen,
    CacheClear(CacheClear),
    DownloadOptions(DownloadInput),
    DownloadCreate(DownloadInput),
    DownloadsList,
    DownloadCancel(Id),
    DownloadRetry(Id),
    DownloadDismiss(Id),
    DownloadSettings,
    #[cfg(any(windows, target_os = "android"))]
    DownloadNaming(DownloadNaming),
    #[cfg(not(any(windows, target_os = "android")))]
    DownloadNaming(Value),
    #[cfg(windows)]
    DownloadDirectory(DownloadDirectory),
    #[cfg(not(windows))]
    DownloadDirectory(Value),
    LibraryList,
    LibraryImport,
    LibraryChooseDirectory,
    LibraryRefreshDirectory(Id),
    LibraryRemoveDirectory(Id),
    LibraryOpen(Id),
    LibraryReveal(Id),
    LibraryRemove(Id),
    #[cfg(target_os = "android")]
    LibraryDelete(Id),
    RecyclePrepare(RecycleTarget),
    RecycleCancel(Token),
    RecycleExecute(Token),
    PlaybackOpen(PlaybackOpen),
    PlaybackRenew(Lease),
    PlaybackClose(Lease),
}

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Source {
    Kuwo,
    Qq,
    Netease,
    Migu,
}

impl Source {
    fn id(self) -> &'static str {
        match self {
            Self::Kuwo => "kuwo",
            Self::Qq => "qq",
            Self::Netease => "netease",
            Self::Migu => "migu",
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Identity {
    provider_id: Source,
    platform_id: String,
}

impl Identity {
    fn validate(&self) -> Result<(), String> {
        if !provider::common::valid_id(self.provider_id.id(), &self.platform_id) {
            return Err("invalid_input".into());
        }
        Ok(())
    }

    fn checked(self) -> Result<Value, String> {
        self.validate()?;
        serde_json::to_value(self).map_err(|_| "invalid_input".into())
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Search {
    provider_id: Source,
    query: String,
    limit: u16,
    cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Palette {
    url: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CachedCover {
    identity: Identity,
    cover: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
#[cfg_attr(not(windows), allow(dead_code))]
enum QueueCover {
    Local {
        #[serde(rename = "fileId")]
        file_id: String,
    },
    Online {
        track: Identity,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct QueueCovers {
    entries: Vec<QueueCover>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Scope {
    Cover,
    Lyrics,
    All,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CacheClear {
    scope: Scope,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Id {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Token {
    token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Lease {
    playback_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(not(windows), allow(dead_code))]
struct RecycleTarget {
    id: String,
    path_hint: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaybackOpen {
    identity: Identity,
}

#[cfg(any(windows, target_os = "android"))]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DownloadNaming {
    naming: Naming,
}

#[cfg(windows)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DownloadDirectory {
    action: DirectoryAction,
}

#[derive(Deserialize, Serialize, Default)]
#[serde(rename_all = "lowercase")]
enum Quality {
    #[default]
    Auto,
    Standard,
    High,
    Lossless,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum OutputMode {
    Original,
    #[serde(rename = "mp3_320")]
    Mp3_320,
    #[serde(rename = "mp3_192")]
    Mp3_192,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Codec {
    Flac,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(not(windows), allow(dead_code))]
struct DownloadInput {
    identity: Identity,
    #[serde(default)]
    quality: Quality,
    output_mode: Option<OutputMode>,
    expected_source_codec: Option<Codec>,
    #[serde(default)]
    save_as: bool,
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    cover: Option<String>,
}

#[cfg(any(windows, target_os = "android"))]
impl DownloadInput {
    fn checked(self) -> Result<Value, String> {
        self.identity.validate()?;
        serde_json::to_value(self).map_err(|_| "invalid_input".into())
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Fault {
    code: &'static str,
    message: &'static str,
    status: u16,
    retryable: bool,
}

impl Fault {
    fn from_code(code: &str) -> Self {
        let (code, status, retryable, message) = match code {
            "invalid_input" => ("invalid_input", 422, false, "输入参数无效"),
            "playback_expired" => ("playback_expired", 410, false, "播放会话已过期，请重新播放"),
            "track_not_found" => ("track_not_found", 404, false, "该记录不存在"),
            "access_denied" => ("access_denied", 403, false, "来源未授权此操作"),
            "capability_unsupported" => (
                "capability_unsupported",
                415,
                false,
                "当前来源或位置暂不支持此操作",
            ),
            "untrusted_media" => (
                "untrusted_media",
                502,
                false,
                "来源返回了不受信任的媒体地址",
            ),
            "anonymous_media_unavailable" | "media_unavailable" => {
                ("media_unavailable", 409, true, "当前媒体或所选品质不可用")
            }
            "auth_required" => ("auth_required", 403, false, "此曲目需要来源授权"),
            "preview_only" => ("preview_only", 403, false, "此曲目只提供试听"),
            "encrypted_media" => ("encrypted_media", 415, false, "此曲目使用不支持的加密媒体"),
            "upstream_failure" => ("upstream_failure", 502, true, "来源暂时无法连接，请重试"),
            "source_verification_failed" => (
                "source_verification_failed",
                502,
                false,
                "无法确认来源提供的曲目身份或格式",
            ),
            "media_capacity" => ("media_capacity", 503, true, "媒体容量已满，请稍后重试"),
            "upstream_timeout" => ("upstream_timeout", 504, true, "来源请求超时，请重试"),
            "upstream_invalid_response" => {
                ("upstream_invalid_response", 502, true, "来源返回的响应异常")
            }
            "upstream_rate_limited" => (
                "upstream_rate_limited",
                429,
                true,
                "来源请求过于频繁，请稍后再试",
            ),
            "provider_context_rejected" => (
                "provider_context_rejected",
                502,
                false,
                "来源未接受当前请求上下文",
            ),
            "download_shutting_down" => (
                "download_shutting_down",
                409,
                false,
                "拾音正在退出，无法开始新下载",
            ),
            "download_history_unavailable" => (
                "download_history_unavailable",
                503,
                true,
                "无法读取或保存下载设置与记录，请检查应用配置目录",
            ),
            "download_history_invalid" => (
                "download_history_invalid",
                503,
                false,
                "下载记录文件无法读取，原文件未改动",
            ),
            "local_directory_unavailable" => (
                "local_directory_unavailable",
                503,
                true,
                "目录暂不可用，已有记录已保留",
            ),
            "local_library_unavailable" => (
                "local_library_unavailable",
                503,
                true,
                "无法读取或保存本地歌曲记录",
            ),
            "local_recycle_unavailable" => (
                "local_recycle_unavailable",
                415,
                false,
                "此位置无法使用系统回收站。可取消勾选，仅从曲库移除。",
            ),
            "local_recycle_identity_unavailable" => (
                "local_recycle_identity_unavailable",
                409,
                false,
                "Windows 无法读取此文件的身份，无法安全回收。",
            ),
            "local_recycle_unsafe_path" => (
                "local_recycle_unsafe_path",
                403,
                false,
                "此文件位置无法安全回收。",
            ),
            "local_recycle_changed" => (
                "local_recycle_changed",
                409,
                false,
                "文件或曲库记录已变化，请刷新列表后重新确认。",
            ),
            "local_recycle_plan_invalid" => (
                "local_recycle_plan_invalid",
                410,
                false,
                "删除确认已过期或失效，请重新打开删除窗口。",
            ),
            "local_recycle_cancelled" => (
                "local_recycle_cancelled",
                409,
                false,
                "系统已取消回收，曲库记录已保留。",
            ),
            "local_recycle_failed" => (
                "local_recycle_failed",
                503,
                false,
                "系统回收失败，请检查文件占用及回收站。",
            ),
            "local_recycle_uncertain" => (
                "local_recycle_uncertain",
                503,
                false,
                "系统没有确认回收结果。请检查原文件和回收站，曲库记录已保留。",
            ),
            "local_unsupported" => (
                "local_unsupported",
                415,
                false,
                "请选择可播放的 MP3 或 FLAC 文件",
            ),
            "saved_file_missing" => (
                "saved_file_missing",
                404,
                false,
                "文件已移动、删除或访问授权失效",
            ),
            "local_media_not_seekable" => (
                "local_media_not_seekable",
                415,
                false,
                "此文件来源无法提供可拖动的音频",
            ),
            "file_exists" => (
                "file_exists",
                409,
                false,
                "目标文件已存在，请选择其他名称或位置",
            ),
            "file_io_error" => ("file_io_error", 503, true, "无法访问文件，请检查所选位置"),
            _ => ("internal_error", 500, false, "操作失败，请重试"),
        };
        Self {
            code,
            message,
            status,
            retryable,
        }
    }
}

#[cfg(any(windows, target_os = "android"))]
fn selection(value: Value) -> Value {
    if value.is_null() {
        json!({ "status": "cancelled" })
    } else {
        json!({ "status": "selected", "value": value })
    }
}

fn renew(sessions: &sessions::Sessions, id: &str) -> Result<Value, String> {
    if !sessions.renew(id) {
        return Err("playback_expired".into());
    }
    Ok(Value::Null)
}

#[cfg(any(windows, target_os = "android"))]
async fn download_settings(state: &CoreState, naming: Option<Naming>) -> Result<Value, String> {
    let downloads = state.downloads.clone();
    tauri::async_runtime::spawn_blocking(move || downloads.settings(naming))
        .await
        .map_err(|_| "download_history_unavailable")?
}

async fn open_track_playback<F, Fut>(
    #[cfg(any(windows, target_os = "android"))] downloads: &crate::downloads::Downloads,
    sessions: &sessions::Sessions,
    port: u16,
    identity: Value,
    online_resolve: F,
) -> Result<Value, String>
where
    F: FnOnce(Value) -> Fut,
    Fut: std::future::Future<
        Output = Result<(provider::Media, String, fallback::IdentityEvidence), String>,
    >,
{
    #[cfg(any(windows, target_os = "android"))]
    if let Some((id, file_id, representation)) = {
        let lookup_downloads = downloads.clone();
        let lookup_identity = identity.clone();
        let lookup_sessions = sessions.clone();
        tauri::async_runtime::spawn_blocking(move || {
            #[cfg(target_os = "android")]
            let _locked = lookup_downloads.android.as_ref()?.files.lock().ok()?;
            let hit = lookup_downloads.preferred_downloaded_playback(&lookup_identity)?;
            #[cfg(windows)]
            let id = lookup_sessions.insert_track_local(lookup_identity, hit.path, hit.mime);
            #[cfg(target_os = "android")]
            let id = lookup_sessions.insert_local_entry(
                Some(lookup_identity),
                crate::local_audio::LocalAudio::Android(hit.descriptor),
                hit.mime,
            );
            Some((id, hit.file_id, hit.representation))
        })
        .await
        .ok()
        .flatten()
    } {
        return Ok(json!({
            "playbackId": id,
            "streamUrl": format!("http://127.0.0.1:{port}/api/playback/{id}/stream"),
            "expiresInSeconds": 120,
            "identity": identity,
            "playbackSource": "downloaded",
            "localFileId": file_id,
            "representation": representation,
        }));
    }

    let (media, route, _) = online_resolve(identity.clone()).await?;
    let id = sessions.insert_track_media(identity.clone(), route, media);
    Ok(json!({
        "playbackId": id,
        "streamUrl": format!("http://127.0.0.1:{port}/api/playback/{id}/stream"),
        "expiresInSeconds": 120,
        "identity": identity,
        "playbackSource": "online",
    }))
}

#[tauri::command]
pub(crate) async fn core_request(
    window: tauri::WebviewWindow,
    request: Value,
    state: tauri::State<'_, CoreState>,
) -> Result<Value, Fault> {
    if window.label() != "main" {
        return Err(Fault::from_code("access_denied"));
    }
    let request = serde_json::from_value(request).map_err(|_| Fault::from_code("invalid_input"))?;
    dispatch(&state, request)
        .await
        .map_err(|code| Fault::from_code(&code))
}

async fn dispatch(state: &CoreState, request: Operation) -> Result<Value, String> {
    use Operation::*;
    match request {
        ProvidersList => Ok(provider::catalog()),
        SearchPage(input) => {
            let body = serde_json::to_value(input).map_err(|_| "invalid_input")?;
            let mut page =
                provider::search_with_qq_router(&state.client, &state.qq_search, &body).await?;
            covers::Covers::map_page(&mut page);
            #[cfg(any(windows, target_os = "android"))]
            state.downloads.register(&mut page);
            Ok(page)
        }
        PaletteRelay(input) => {
            let url = &input.url;
            let relay = state
                .covers
                .register_palette(url, state.port)
                .ok_or("untrusted_media")?;
            Ok(json!({"url": relay}))
        }
        LyricsGet(identity) => {
            let body = identity.checked()?;
            match &state.covers.1 {
                Some(cache) => cache.lyrics(&state.client, &body).await,
                None => lyrics::get(&state.client, &body).await,
            }
        }
        CachedCover(input) => {
            let identity = input.identity.checked()?;
            let cover = match &state.covers.1 {
                Some(cache) => {
                    cache
                        .cover(&state.covers, &identity, input.cover.as_deref(), state.port)
                        .await
                }
                None => None,
            };
            Ok(json!({"cover":cover}))
        }
        QueueCovers(input) => {
            if input.entries.len() > 200 {
                return Err("invalid_input".into());
            }
            let entries = input
                .entries
                .into_iter()
                .map(|entry| match entry {
                    #[cfg(windows)]
                    QueueCover::Local { file_id } => Ok(json!({ "fileId": file_id })),
                    #[cfg(not(windows))]
                    QueueCover::Local { .. } => Err("capability_unsupported".into()),
                    QueueCover::Online { track } => Ok(json!({ "track": track.checked()? })),
                })
                .collect::<Result<Vec<_>, String>>()?;
            let (cache, port) = (state.covers.1.clone(), state.port);
            #[cfg(windows)]
            let downloads = state.downloads.clone();
            tauri::async_runtime::spawn_blocking(move || {
                #[cfg(windows)]
                let mut local = std::collections::HashMap::new();
                #[cfg(windows)]
                if entries.iter().any(|entry| entry["fileId"].is_string()) {
                    let (records, excluded) = downloads.library_snapshot()?;
                    let mut keys = std::collections::HashMap::new();
                    for record in records {
                        let id = keys
                            .entry(record.path.clone())
                            .or_insert_with(|| local_library::path_key(&record.path));
                        if !excluded.contains(id) {
                            local.entry(id.clone()).or_insert(record.identity);
                        }
                    }
                }
                let tracks = entries
                    .iter()
                    .map(|entry| match entry["fileId"].as_str() {
                        #[cfg(windows)]
                        Some(id) => local.get(id),
                        _ => entry.get("track"),
                    })
                    .collect::<Vec<_>>();
                let urls = cache.map_or_else(
                    || vec![None; entries.len()],
                    |cache| cache.indexed_covers(&tracks, port),
                );
                Ok(json!(urls))
            })
            .await
            .map_err(|_| "local_library_unavailable")?
        }
        CacheSettings => {
            let cache = state.covers.1.as_ref().ok_or("capability_unsupported")?;
            Ok(json!({"directory":cache.directory()}))
        }
        #[cfg(windows)]
        CacheOpen => {
            let cache = state.covers.1.as_ref().ok_or("capability_unsupported")?;
            std::process::Command::new("explorer.exe")
                .arg(cache.directory())
                .spawn()
                .map_err(|_| "file_io_error")?;
            Ok(json!({"directory":cache.directory()}))
        }
        CacheClear(input) => {
            let scope = match input.scope {
                Scope::Cover => media_cache::ClearScope::Cover,
                Scope::Lyrics => media_cache::ClearScope::Lyrics,
                Scope::All => media_cache::ClearScope::All,
            };
            #[cfg(any(windows, target_os = "android"))]
            let clear = {
                let downloads = state.downloads.clone();
                move || downloads.clear_media_cache(scope)
            };
            #[cfg(not(any(windows, target_os = "android")))]
            let clear = {
                let cache = state.covers.1.clone().ok_or("capability_unsupported")?;
                move || {
                    cache
                        .clear(&[], scope)
                        .map_err(|_| "file_io_error".to_string())
                }
            };
            tauri::async_runtime::spawn_blocking(clear)
                .await
                .map_err(|_| "file_io_error")??;
            Ok(Value::Null)
        }
        #[cfg(any(windows, target_os = "android"))]
        DownloadOptions(input) => Ok(state
            .downloads
            .options(&state.client, &input.checked()?)
            .await),
        #[cfg(any(windows, target_os = "android"))]
        DownloadCreate(input) => state
            .downloads
            .create(&state.client, &input.checked()?)
            .await
            .map(selection),
        #[cfg(any(windows, target_os = "android"))]
        DownloadsList => {
            let downloads = state.downloads.clone();
            tauri::async_runtime::spawn_blocking(move || downloads.poll())
                .await
                .map_err(|_| "download_history_unavailable")?
        }
        #[cfg(any(windows, target_os = "android"))]
        DownloadSettings => download_settings(state, None).await,
        #[cfg(any(windows, target_os = "android"))]
        DownloadNaming(input) => download_settings(state, Some(input.naming)).await,
        #[cfg(windows)]
        DownloadDirectory(input) => state.downloads.directory(input.action).await.map(selection),
        #[cfg(windows)]
        request @ (LibraryList
        | LibraryImport
        | LibraryChooseDirectory
        | LibraryRefreshDirectory(_)
        | LibraryRemoveDirectory(_)) => {
            let change = match request {
                LibraryImport => Some(local_library::Change::Import),
                LibraryChooseDirectory => Some(local_library::Change::ChooseDirectory),
                LibraryRefreshDirectory(input) => {
                    Some(local_library::Change::RefreshDirectory(input.id))
                }
                LibraryRemoveDirectory(input) => {
                    Some(local_library::Change::RemoveDirectory(input.id))
                }
                _ => None,
            };
            let changed = change.is_some();
            if let Some(change) = change {
                if !local_library::change(&state.downloads, change).await? {
                    return Ok(selection(Value::Null));
                }
            }
            let downloads = state.downloads.clone();
            let library = state.library.clone();
            let (cache, port) = (state.covers.1.clone(), state.port);
            let snapshot = tauri::async_runtime::spawn_blocking(move || {
                let (records, excluded, sources) = downloads.access_history(|history| {
                    history.reconcile();
                    let db = history.db.lock();
                    let (records, excluded) = history.snapshot(&db)?;
                    Ok((records, excluded, local_library::sources(&db)?))
                })?;
                let mut view = library
                    .lock()
                    .unwrap()
                    .view(&sources, records.clone(), &excluded);
                if let Some(cache) = cache {
                    cache.decorate_library(&mut view, &records, port);
                }
                Ok::<_, String>(view)
            })
            .await
            .map_err(|_| "local_library_unavailable")??;
            Ok(if changed {
                selection(snapshot)
            } else {
                snapshot
            })
        }
        #[cfg(windows)]
        RecyclePrepare(input) => {
            let id = input.id;
            let path_hint = input.path_hint.map(std::path::PathBuf::from);
            let downloads = state.downloads.clone();
            let protected = state.protected_paths.clone();
            let target = tauri::async_runtime::spawn_blocking(move || {
                downloads.access_history(|history| {
                    delete_plan::Target::resolve(history, &id, path_hint.as_deref(), &protected)
                })
            })
            .await
            .map_err(|_| "local_library_unavailable")??;
            let name = target
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            let token = state.delete_plans.lock().unwrap().prepare(target);
            Ok(json!({"token": token, "name": name}))
        }
        #[cfg(windows)]
        RecycleCancel(input) => {
            let token = &input.token;
            state.delete_plans.lock().unwrap().cancel(token);
            Ok(Value::Null)
        }
        #[cfg(windows)]
        RecycleExecute(input) => {
            let token = &input.token;
            let target = state.delete_plans.lock().unwrap().take(token)?;
            let downloads = state.downloads.clone();
            let protected = state.protected_paths.clone();
            tauri::async_runtime::spawn_blocking(move || {
                downloads.access_history(|history| {
                    let saved = target.execute(history, &protected)?;
                    Ok(json!({"historySaved": saved}))
                })
            })
            .await
            .map_err(|_| "local_recycle_uncertain")?
        }
        #[cfg(windows)]
        LibraryOpen(Id { ref id })
        | LibraryReveal(Id { ref id })
        | LibraryRemove(Id { ref id }) => {
            let remove = matches!(request, LibraryRemove(_));
            let reveal = matches!(request, LibraryReveal(_));
            let id = id.clone();
            let downloads = state.downloads.clone();
            let (covers, port) = (state.covers.clone(), state.port);
            let (client, sessions) = (state.client.clone(), state.sessions.clone());
            tauri::async_runtime::spawn_blocking(move || {
                let song = downloads.access_history(|history| {
                    history.reconcile();
                    let (records, excluded, sources) = {
                        let db = history.db.lock();
                        let (records, excluded) = history.snapshot(&db)?;
                        if excluded.contains(&id) {
                            return Err("saved_file_missing".into());
                        }
                        (records, excluded, local_library::sources(&db)?)
                    };
                    let mut songs =
                        local_library::Library::songs(&sources, records, &mut Default::default());
                    let song = songs
                        .remove(&id)
                        .filter(|song| !excluded.contains(&song.id))
                        .ok_or("saved_file_missing")?;
                    if remove {
                        history.remove_song(&song.path, &id)?;
                        return Ok(None);
                    }
                    Ok(Some(song))
                })?;
                let Some(song) = song else {
                    return Ok(Value::Null);
                };
                let file = song.playback_path()?;
                if reveal {
                    crate::downloads::reveal_file(&file)?;
                    return Ok(Value::Null);
                }
                let track = song.download_identity.as_ref();
                let cache = covers.1.as_ref();
                let cover = track.and_then(|track| cache?.cached_for_track(track, port));
                let lyrics = track.and_then(|track| cache?.cached_lyrics(track));
                if cover.is_none() || lyrics.is_none() {
                    if let (Some(track), Some(cache)) = (track.cloned(), cache.cloned()) {
                        tauri::async_runtime::spawn(async move {
                            let _ = tokio::join!(
                                cache.cover(&covers, &track, None, port),
                                cache.lyrics(&client, &track)
                            );
                        });
                    }
                }
                let mime = match song.format {
                    "mp3" => "audio/mpeg",
                    "flac" => "audio/flac",
                    _ => "audio/mp4",
                };
                let playback_id = sessions.insert_local(file, mime);
                Ok(json!({"playbackId":playback_id,"streamUrl":format!(
                    "http://127.0.0.1:{port}/api/playback/{playback_id}/stream"
                ),"cover":cover,"lyrics":lyrics}))
            })
            .await
            .map_err(|_| "local_library_unavailable")?
        }
        #[cfg(target_os = "android")]
        LibraryList | LibraryImport => {
            let downloads = state.downloads.clone();
            let storage = downloads.android.clone().ok_or("capability_unsupported")?;
            let chosen = if matches!(request, LibraryImport) {
                let (items, denied) = storage.choose().await?;
                if items.is_empty() {
                    return if denied > 0 {
                        Err("saved_file_missing".into())
                    } else {
                        Ok(selection(Value::Null))
                    };
                }
                Some((items, denied))
            } else {
                None
            };
            tauri::async_runtime::spawn_blocking(move || {
                let _locked = storage.files.lock().unwrap();
                downloads.access_history(|history| {
                    if let Some((items, denied)) = chosen {
                        let rejected = storage.import(history, items)? + denied as usize;
                        let mut snapshot = storage.library(history)?;
                        snapshot["rejected"] = json!(rejected);
                        Ok(selection(snapshot))
                    } else {
                        storage.library(history)
                    }
                })
            })
            .await
            .map_err(|_| "local_library_unavailable")?
        }
        #[cfg(target_os = "android")]
        LibraryOpen(Id { ref id })
        | LibraryRemove(Id { ref id })
        | LibraryDelete(Id { ref id }) => {
            let opening = matches!(request, LibraryOpen(_));
            let delete = matches!(request, LibraryDelete(_));
            let id = id.clone();
            let downloads = state.downloads.clone();
            let storage = downloads.android.clone().ok_or("capability_unsupported")?;
            let (port, sessions) = (state.port, state.sessions.clone());
            tauri::async_runtime::spawn_blocking(move || {
                let _locked = storage.files.lock().unwrap();
                downloads.access_history(|history| {
                    if !opening {
                        storage.remove(history, &sessions, &id, delete)?;
                        return Ok(Value::Null);
                    }
                    let sound = storage.open_library(history, &id)?;
                    let playback_id = sessions.insert_local_entry(
                        None,
                        crate::local_audio::LocalAudio::Android(sound.descriptor),
                        sound.mime,
                    );
                    Ok(json!({"playbackId":playback_id,"streamUrl":format!(
                        "http://127.0.0.1:{port}/api/playback/{playback_id}/stream"
                    )}))
                })
            })
            .await
            .map_err(|_| "local_library_unavailable")?
        }
        PlaybackOpen(input) => {
            let identity = input.identity.checked()?;
            let client = state.client.clone();
            let fallbacks = &state.fallbacks;
            open_track_playback(
                #[cfg(any(windows, target_os = "android"))]
                &state.downloads,
                &state.sessions,
                state.port,
                identity,
                |id| async move { fallback::resolve(&client, fallbacks, &id).await },
            )
            .await
        }
        #[cfg(any(windows, target_os = "android"))]
        DownloadCancel(input) => {
            state
                .downloads
                .operate(&input.id, "cancel", &state.client)
                .await
        }
        #[cfg(any(windows, target_os = "android"))]
        DownloadRetry(input) => state
            .downloads
            .operate(&input.id, "retry", &state.client)
            .await
            .map(selection),
        #[cfg(any(windows, target_os = "android"))]
        DownloadDismiss(input) => {
            state
                .downloads
                .operate(&input.id, "remove", &state.client)
                .await
        }
        PlaybackClose(input) => {
            state.sessions.close(&input.playback_id);
            Ok(Value::Null)
        }
        PlaybackRenew(input) => renew(&state.sessions, &input.playback_id),
        #[cfg(not(windows))]
        _ => Err("capability_unsupported".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_untyped_operations_and_incorrect_payloads() {
        for request in [
            json!({ "path": "/api/providers", "body": null }),
            json!({ "op": "downloadCreate", "payload": { "identity": {"providerId":"qq","platformId":"ab"}, "path": "song.mp3" } }),
            json!({ "op": "recycleExecute", "payload": { "token": 1 } }),
            json!({ "op": "libraryRemove", "payload": { "id": "test", "deleteFile": true } }),
        ] {
            assert!(serde_json::from_value::<Operation>(request).is_err());
        }
    }

    #[test]
    fn shared_online_identity_uses_the_command_validator() {
        let rows: Vec<Value> = serde_json::from_str(include_str!(
            "../../../tests/fixtures/contracts/identity.json"
        ))
        .unwrap();
        for row in rows {
            let op = serde_json::from_value::<Operation>(json!({
                "op": "lyricsGet", "payload": row["identity"]
            }));
            let accepted =
                matches!(op, Ok(Operation::LyricsGet(identity)) if identity.validate().is_ok());
            assert_eq!(
                accepted,
                row["valid"].as_bool().unwrap(),
                "{}",
                row["identity"]
            );
        }
    }

    #[test]
    fn missing_session_is_expired_and_close_is_idempotent() {
        let sessions = sessions::Sessions::new();
        sessions.close("missing");
        sessions.close("missing");
        let fault = Fault::from_code(&renew(&sessions, "missing").unwrap_err());
        assert_eq!(fault.code, "playback_expired");
        assert_eq!(fault.status, 410);
        assert!(!fault.retryable);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn playback_open_prefers_best_verified_downloaded_file_with_zero_online_calls() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        fn mp3_bytes(bitrate_byte: u8, frame_len: usize) -> Vec<u8> {
            let mut frame = vec![0u8; frame_len];
            frame[..4].copy_from_slice(&[0xFF, 0xFB, bitrate_byte, 0x00]);
            frame.repeat(12)
        }

        let dir = tempfile::tempdir().unwrap();
        let db = crate::storage::Database::open(&dir.path().join("music-core.sqlite3")).unwrap();
        let downloads = crate::downloads::Downloads::with_database(db.clone(), dir.path().to_path_buf());
        let sessions = sessions::Sessions::new();
        let client = reqwest::Client::new();
        let port = crate::transport::start(crate::transport::Transport {
            sessions: sessions.clone(),
            client: client.clone(),
        })
        .await
        .unwrap();

        let target = json!({"providerId": "qq", "platformId": "002Px9gW4PaMli"});
        let other_version = json!({"providerId": "qq", "platformId": "003VVBVj17bI1J"});
        let online_calls = Arc::new(AtomicUsize::new(0));

        let run_open = |id: Value| {
            let downloads = downloads.clone();
            let sessions = sessions.clone();
            let online_calls = online_calls.clone();
            async move {
                open_track_playback(&downloads, &sessions, port, id, |_| async move {
                    online_calls.fetch_add(1, Ordering::SeqCst);
                    Ok((
                        provider::Media {
                            url: "https://ws.stream.qqmusic.qq.com/online.m4a".into(),
                            headers: Default::default(),
                        },
                        "official".into(),
                        fallback::IdentityEvidence::Native,
                    ))
                })
                .await
            }
        };

        // 1. 未下载时走原有在线解析
        let first = run_open(target.clone()).await.unwrap();
        assert_eq!(first["playbackSource"], "online");
        assert_eq!(online_calls.load(Ordering::SeqCst), 1);

        // 2. 写入标准品质（128 kbps MP3）下载成品 → 命中本地，上游调用次数不增加
        let std_path = dir.path().join("qiyu-std.mp3");
        let std_raw = mp3_bytes(0x90, 417);
        std::fs::write(&std_path, &std_raw).unwrap();
        downloads
            .access_history(|h| {
                h.add(crate::download_history::SavedDownload {
                    id: "dl-std".into(),
                    identity: target.clone(),
                    title: "这世界那么多人 (Live|典藏)".into(),
                    artist: "齐豫".into(),
                    path: std_path.clone(),
                    format: "mp3".into(),
                    size_bytes: std_raw.len() as u64,
                    saved_at: 1000,
                    source_preserved: false,
                })
            })
            .unwrap();

        let hit_std = run_open(target.clone()).await.unwrap();
        assert_eq!(hit_std["playbackSource"], "downloaded");
        assert_eq!(hit_std["identity"], target);
        assert_eq!(hit_std["representation"]["codec"], "mp3");
        assert!(hit_std["representation"]["bitrateBps"]
            .as_u64()
            .is_some_and(|rate| rate.abs_diff(128_000) <= 1_000));
        assert!(!hit_std.to_string().contains("qiyu-std.mp3"));
        assert_eq!(online_calls.load(Ordering::SeqCst), 1);

        // 3. 验证 Axum 本地流式传输 HEAD / Range 206 / 416 与关闭后 410
        let stream_url = hit_std["streamUrl"].as_str().unwrap();
        let head = client.head(stream_url).send().await.unwrap();
        assert_eq!(head.status(), 200);
        assert_eq!(head.headers()["content-length"], std_raw.len().to_string());
        let partial = client
            .get(stream_url)
            .header("range", "bytes=0-15")
            .send()
            .await
            .unwrap();
        assert_eq!(partial.status(), 206);
        assert_eq!(partial.bytes().await.unwrap().len(), 16);
        let oob = client
            .get(stream_url)
            .header("range", format!("bytes={}-", std_raw.len()))
            .send()
            .await
            .unwrap();
        assert_eq!(oob.status(), 416);
        sessions.close(hit_std["playbackId"].as_str().unwrap());
        assert_eq!(client.get(stream_url).send().await.unwrap().status(), 410);

        // 4. 同名不同版本（Live 普通版）绝不误命中典藏版下载文件
        let diff_ver = run_open(other_version).await.unwrap();
        assert_eq!(diff_ver["playbackSource"], "online");
        assert_eq!(online_calls.load(Ordering::SeqCst), 2);

        // 5. 同曲再下载更高品质（320 kbps MP3）→ 优先选 320 kbps（即使 saved_at 更早也按品质胜出）
        let high_path = dir.path().join("qiyu-high.mp3");
        let high_raw = mp3_bytes(0xE0, 1044);
        std::fs::write(&high_path, &high_raw).unwrap();
        downloads
            .access_history(|h| {
                h.add(crate::download_history::SavedDownload {
                    id: "dl-high".into(),
                    identity: target.clone(),
                    title: "这世界那么多人 (Live|典藏)".into(),
                    artist: "齐豫".into(),
                    path: high_path.clone(),
                    format: "mp3".into(),
                    size_bytes: high_raw.len() as u64,
                    saved_at: 900,
                    source_preserved: false,
                })
            })
            .unwrap();
        let hit_high = run_open(target.clone()).await.unwrap();
        assert_eq!(hit_high["playbackSource"], "downloaded");
        assert!(hit_high["representation"]["bitrateBps"]
            .as_u64()
            .is_some_and(|rate| rate.abs_diff(320_000) <= 1_000));
        assert_eq!(online_calls.load(Ordering::SeqCst), 2);
        sessions.close(hit_high["playbackId"].as_str().unwrap());

        // 6. 高品质文件被删除/损坏且标准品质被排除后，下一次打开平滑回退在线解析
        std::fs::remove_file(&high_path).unwrap();
        let std_id = local_library::path_key(&std_path);
        downloads
            .access_history(|h| h.remove_song(&std_path, &std_id))
            .unwrap();
        let fallback_online = run_open(target).await.unwrap();
        assert_eq!(fallback_online["playbackSource"], "online");
        assert_eq!(online_calls.load(Ordering::SeqCst), 3);
    }
}
