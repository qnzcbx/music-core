#[cfg(any(target_os = "android", test))]
mod android_publish;
#[cfg(target_os = "android")]
mod android_storage;
mod covers;
mod core_ipc;
#[cfg(windows)]
mod delete_plan;
#[cfg(any(windows, target_os = "android"))]
mod download_history;
#[cfg(any(windows, target_os = "android"))]
mod download_media;
#[cfg(any(windows, target_os = "android"))]
mod download_resolver;
#[cfg(any(windows, target_os = "android"))]
mod downloads;
mod fallback;
mod local_audio;
#[cfg(windows)]
mod local_library;
mod lyrics;
mod media_cache;
#[cfg(windows)]
mod platform;
mod provider;
mod sessions;
mod storage;
#[cfg(windows)]
mod transcode;
mod transport;
#[cfg(windows)]
use platform::windows::{desktop_lyrics, desktop_tray, desktop_window};
use serde_json::{json, Value};
use tauri::{Emitter, Manager};

struct CoreState {
    sessions: sessions::Sessions,
    #[cfg(windows)]
    delete_plans: std::sync::Mutex<delete_plan::Plans>,
    #[cfg(windows)]
    protected_paths: Vec<std::path::PathBuf>,
    client: reqwest::Client,
    port: u16,
    fallbacks: fallback::Config,
    covers: covers::Covers,
    #[cfg(any(windows, target_os = "android"))]
    downloads: downloads::Downloads,
    #[cfg(windows)]
    library: std::sync::Arc<std::sync::Mutex<local_library::Library>>,
    qq_search: provider::qq::QqSearchRouter,
}

#[tauri::command]
async fn native_platform(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, CoreState>,
) -> Result<Value, ()> {
    #[cfg(windows)]
    let tray = desktop_tray::available(window.app_handle());
    #[cfg(not(windows))]
    let tray = false;
    #[cfg(windows)]
    let hidden = desktop_window::hidden(&window);
    #[cfg(not(windows))]
    let hidden = false;
    #[cfg(windows)]
    let lyrics_visible = window
        .get_webview_window("desktop-lyrics")
        .is_some_and(|lyrics| lyrics.is_visible().unwrap_or(false));
    #[cfg(not(windows))]
    let lyrics_visible = false;
    #[cfg(target_os = "android")]
    let downloads = {
        let manager = state.downloads.clone();
        tauri::async_runtime::spawn_blocking(move || {
            manager.initialize_android().is_ok()
                && manager.android.as_ref().is_some_and(android_storage::AndroidStorage::public_downloads)
        })
        .await
        .unwrap_or(false)
    };
    #[cfg(not(target_os = "android"))]
    let downloads = cfg!(windows);
    Ok(json!({
        "os": std::env::consts::OS,
        "window": window.label(),
        "mediaPort": state.port,
        "downloads": downloads,
        "localLibrary": cfg!(any(windows, target_os = "android")),
        "tray": tray,
        "desktopLyrics": cfg!(windows),
        "recycle": cfg!(windows),
        "mediaCache": state.covers.1.is_some(),
        "hidden": hidden,
        "lyricsVisible": lyrics_visible
    }))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    #[cfg(windows)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
        desktop_window::restore(app);
    }));
    #[cfg(target_os = "android")]
    let builder = builder.plugin(android_storage::plugin());
    let builder = builder
        .setup(|app| {
            let fallbacks = fallback::Config::from_env().map_err(std::io::Error::other)?;
            let sessions = sessions::Sessions::new();
            let client = reqwest::Client::builder()
                .user_agent("Mozilla/5.0")
                .referer(false)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(std::time::Duration::from_secs(10))
                .read_timeout(std::time::Duration::from_secs(30))
                .build()?;
            let data_dir = app.path().app_data_dir()?;
            let db = storage::Database::open(&data_dir.join("music-core.sqlite3"))?;
            let mut covers = covers::Covers::default();
            covers.1 = media_cache::MediaCache::open(&data_dir.join("media-cache"), db.clone())
                .map_err(|error| {
                    eprintln!("媒体缓存不可用: {error}");
                })
                .ok();
            let port = tauri::async_runtime::block_on(transport::start_with_covers(
                transport::Transport {
                    sessions: sessions.clone(),
                    client: client.clone(),
                },
                covers.clone(),
            ))?;
            if let Some(cache) = covers.1.clone() {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    loop {
                        cache.cover_changed().await;
                        let _ = handle.emit("cached-covers-changed", ());
                    }
                });
            }
            let cleanup = sessions.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    cleanup.prune();
                }
            });
            app.manage(CoreState {
                sessions: sessions.clone(),
                #[cfg(windows)]
                delete_plans: Default::default(),
                #[cfg(windows)]
                protected_paths: {
                    let mut paths = vec![
                        data_dir,
                        app.path().app_config_dir()?,
                        app.path().app_local_data_dir()?,
                        app.path().resource_dir()?,
                    ];
                    paths.extend(
                        ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"]
                            .into_iter()
                            .filter_map(std::env::var_os)
                            .map(std::path::PathBuf::from),
                    );
                    paths
                },
                client,
                port,
                fallbacks,
                covers: covers.clone(),
                #[cfg(windows)]
                library: std::sync::Arc::new(std::sync::Mutex::new(local_library::Library::new())),
                qq_search: provider::qq::QqSearchRouter::new(),
                #[cfg(windows)]
                downloads: {
                    let mut downloads = downloads::Downloads::with_database(
                        db,
                        app.path().audio_dir()?.join("拾音"),
                    );
                    downloads.media_covers = covers.clone();
                    downloads.sessions = Some(sessions.clone());
                    downloads.tools_dir = Some(app.path().resource_dir()?.join("tools"));
                    downloads
                },
                #[cfg(target_os = "android")]
                downloads: {
                    let storage = android_storage::AndroidStorage::new(
                        app.state::<tauri::plugin::PluginHandle<tauri::Wry>>().inner().clone(),
                        data_dir.join("android-downloads"),
                    );
                    let mut downloads = downloads::Downloads::with_database(db, storage.temp_dir());
                    downloads.android = Some(storage);
                    downloads.media_covers = covers.clone();
                    downloads.sessions = Some(sessions.clone());
                    let startup = downloads.clone();
                    tauri::async_runtime::spawn_blocking(move || {
                        if let Err(error) = startup.initialize_android() {
                            eprintln!("Android 下载初始化失败: {error}");
                        }
                    });
                    downloads
                },
            });
            #[cfg(windows)]
            if let Err(error) = desktop_window::setup(app.handle()).and_then(|_| desktop_tray::setup(app.handle())) {
                eprintln!("系统托盘初始化失败: {error}");
            }
            Ok(())
        });
    #[cfg(windows)]
    let builder = builder.on_window_event(|window, event| {
            desktop_window::on_close(window, event);
            if window.label() == "main" && matches!(event, tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Focused(_)) {
                desktop_window::report_visibility(window);
            }
            if window.label() == "main" && matches!(event, tauri::WindowEvent::Destroyed) {
                if let Some(lyrics) = window.get_webview_window("desktop-lyrics") {
                    let _ = lyrics.destroy();
                }
            }
        });
    #[cfg(any(windows, target_os = "android"))]
    let exit_ready = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    builder
        .invoke_handler(tauri::generate_handler![
            core_ipc::core_request,
            native_platform,
            #[cfg(windows)]
            desktop_window::desktop_close_action,
            #[cfg(windows)]
            desktop_tray::desktop_tray_playback,
            #[cfg(windows)]
            desktop_lyrics::toggle_desktop_lyrics,
            #[cfg(windows)]
            desktop_lyrics::place_desktop_lyrics,
            #[cfg(windows)]
            desktop_lyrics::show_desktop_lyrics,
            #[cfg(windows)]
            desktop_lyrics::toggle_desktop_lyrics_settings,
            #[cfg(windows)]
            desktop_lyrics::desktop_lyrics_settings_window,
            #[cfg(windows)]
            desktop_lyrics::close_desktop_lyrics
        ])
        .build(tauri::generate_context!())
        .expect("拾音应用初始化失败")
        .run(move |app, event| {
            #[cfg(any(windows, target_os = "android"))]
            if let tauri::RunEvent::ExitRequested { api, .. } = &event {
                use std::sync::atomic::Ordering;
                if !exit_ready.load(Ordering::Acquire) {
                    api.prevent_exit();
                    let downloads = app.state::<CoreState>().downloads.clone();
                    if downloads.begin_shutdown() {
                        let app = app.clone();
                        let exit_ready = exit_ready.clone();
                        tauri::async_runtime::spawn(async move {
                            if !downloads
                                .wait_for_shutdown(std::time::Duration::from_secs(8))
                                .await
                            {
                                eprintln!("退出等待超过 8 秒，部分下载资源可能尚未清理");
                            }
                            exit_ready.store(true, Ordering::Release);
                            app.exit(0);
                        });
                    }
                }
            }
            if matches!(event, tauri::RunEvent::Exit) {
                app.state::<CoreState>().sessions.close_all();
            }
        });
}
