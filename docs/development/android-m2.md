# Task 39 · M2.A Android 存储实验

2026-12-11 从 `main` 的 `fd19e1d20aa441527811c8224a2a92988a38761c` 开始，工作区干净。实验使用独立的 `com.musiccore.storageprobe` 调试应用，在 REDMI K80 Pro（Android 16、API 36、ARM64）运行。测试媒体为本机生成的 8 秒 AAC/M4A 合成音，大小 98,499 字节。

## 真机结果

| 验证项 | 结果 |
| --- | --- |
| 临时文件与发布 | 从应用私有缓存流式写入 MediaStore，数据库行从 `IS_PENDING=1` 变为 `0`，系统返回的实际目录为 `Music/拾音/`。 |
| ContentResolver 与 Rust | 获取 `ParcelFileDescriptor` 后交给 Rust 接管关闭。确认文件可 seek、长度正确，同时对同一描述符并发执行首尾 `pread`，每个位置重复 64 次并核对内容。 |
| 格式 | Android 元数据读取返回 `audio/mp4` 和 8,000 毫秒时长。 |
| 应用重启 | 发布应用强制结束并冷启动后，用原 MediaStore URI 重新打开，长度和分段内容仍一致。 |
| 文件管理器及 SAF | HyperOS 文件管理器通过系统选择器找到该音频。用户选中后获得读取授权，SAF 返回独立的文档 URI，经 ContentResolver 和 Rust 重新验证同一组内容。 |
| 独立读取与播放器 | ADB shell 独立读到完整音频，SHA-256 和合成源文件一致。另一个普通 UID 的测试读取端未获系统音频权限，未完成其他播放器的直接播放与发布前可见性对照。 |
| 删除 | 发布应用只删除这条测试 MediaStore 记录。再次打开返回文件不可用，系统查询也无结果。实验应用已从手机移除。 |

本机实验材料位于 `.runtime/m2-storage-probe/`，包括可复现源码、`build/m2-storage-probe.apk`、`device.txt` 和 `android-result.png`。调试 APK 为 467,486 字节，仅含 ARM64 原生库，SHA-256 为 `bd67d2024056c1808ccb3ae0f921c2dd46ad0468179a261489c6eb1738fd3969`。该包使用独立应用 ID。

## 文件身份核对

`download_history::SavedDownload` 将定位器读成 `PathBuf`，保存时 `storage::path_text` 只接受绝对文件路径。`local_library` 通过路径规范化和 Windows 路径键决定文件 ID、排除、目录成员及播放。`Sessions` 保存 `PathBuf`，Axum 在每个 Range 请求中打开该路径。下载引擎也把将来发布的成品当作普通路径预留，再执行无覆盖发布。

同一实验文件经 MediaStore 返回 `content://media/...`，经 HyperOS 文件选择器返回 `content://com.android.fileexplorer.documents/...`。两条 URI 绑定不同的获取授权和删除规则。Android 提供的 `MediaStore.getMediaUri()` 仅支持其文档列出的系统提供者，不能假设适用于这次实际出现的 HyperOS authority。把 URI 作为 `PathBuf`，或以 URI 字面哈希直接代替整个文件身份，会使这个文件在本地索引中被当成两个物理文件，并且无法继续依靠现有的路径保护决定删除范围。[Android MediaStore URI 映射](https://developer.android.com/reference/android/provider/MediaStore#getMediaUri(android.content.Context,%20android.net.Uri))

在内存 SQLite 上加载原始 `storage.sql`，验证带类型前缀的 MediaStore 和 SAF 定位器可同时保存，同一定位器重复插入受 `UNIQUE` 约束，下载记录外键有效，八表结构与 `user_version=1` 保持一致。设备上的正式数据库没有读写变更。现有 `Database::open` 会精确校验 schema SQL，表结构变动需要明确的兼容设计。

## 最小调整方案

1. 在下载历史、曲库和播放会话共享的读取边界使用显式定位器类型，区分 Windows 路径、MediaStore URI、SAF URI。Android 可以用现有 `local_files.path` 持久化带来源标签的定位器，在 `stored_path_key` 保存该平台的索引键。Windows 按原有路径及键读写。单个稳定授权定位器重复导入时去重。不同 authority 只在平台确证等价时合并；缺少证据时保留独立授权，删除决策仍基于媒体所有权或 SAF 明确授权。在线 TrackIdentity、曲库 fileId 与 QueueEntryId 继续各司其职。
2. Kotlin 提供少数平台操作，例如创建待发布行、打开描述符、切换发布状态、打开系统文件选择器和执行已授权删除。Rust 保留解析、下载、真实品质校验、命名和并发控制。为下载分配应用私有 `.part`，验证后从文件流式写入 `IS_PENDING=1` 的新 URI。用 MediaStore 返回的实际名称和大小确认成品。Android 10 以下关闭公共目录下载，最低 SDK 维持 24。SAF 导入继续按实际授予的读取权限决定可用性。[Android 共享媒体](https://developer.android.com/training/data-storage/shared/media) · [Android 文件选择器](https://developer.android.com/training/data-storage/shared/documents-files)
3. 在应用私有目录保留范围明确、可重放的发布日志。日志先持久化生成的任务标记和预定记录 ID，再分配 MediaStore 行并记下 URI。取消或失败时清理自己的待发布行和临时文件。发布后 SQLite 写入失败时，启动时用同一条记录 ID 幂等补写。清理仅匹配本应用拥有且可确定属于该任务的 URI 或待发布标记；其它应用的同名文件不在操作范围内。
4. 播放会话保存受控资源与取消令牌。Android 通过 ContentResolver 获得描述符和合法字节范围，Rust 接管描述符并用 `read_at` 限定在有效的偏移与长度内，复用现有 Axum HEAD、Range、206 和 416。拒绝把管道或未知长度伪装成可 seek 文件。Android 10 以下的 SAF 导入也适用同一可 seek 检查。在线优先逻辑复用 Windows 按正式歌曲身份与已验证品质排序的规则。[ContentResolver 文件描述符](https://developer.android.com/reference/android/content/ContentResolver#openFileDescriptor(android.net.Uri,java.lang.String))

## M2.B–D 实现

用户确认方案后接入现有 Rust 下载引擎。Android 10 及以上启用公共下载，保存位置为 `Music/拾音/`。旧版 Android 保留 SAF 导入和本地播放入口。设置界面根据平台隐藏不可用的目录管理和转码能力。

| 代码位置 | 职责 |
| --- | --- |
| `app/src-tauri/gen/android/app/src/main/java/com/musiccore/android/MusicStorage.kt` | MediaStore 待发布行、所属应用与行代次核对、描述符转移、发布及删除、SAF 选择与持久授权。 |
| `app/src-tauri/src/android_publish.rs` | 持久化发布计划，按待发布标记或已登记 URI 恢复。用正式下载 ID 幂等补写，在提交后清理日志。 |
| `app/src-tauri/src/android_storage.rs`、`download_history.rs` | 复用正式下载索引，保留 URI 来源和 MediaStore 代次，按实际文件重新验证大小、时间和格式，拒绝未经确认的权限合并。 |
| `app/src-tauri/src/downloads.rs`、`core_ipc.rs` | 复用下载解析、品质校验、进度、取消和重试，按 TrackIdentity 优选本地成品，再按需进入在线解析。 |
| `app/src-tauri/src/local_audio.rs`、`sessions.rs`、`transport.rs` | Rust 接管 Android 描述符，按同一个回环播放会话处理 HEAD、Range 及取消，流式读取使用绝对偏移。 |
| `web/src/views/DownloadsView.vue`、`web/src/components/download/`、`web/src/components/DownloadSettings.vue` | 复用下载任务和曲库界面，提供 SAF 导入、保存位置、文件详情与明确的删除确认。 |

Windows 的定位值和既有文件 ID 继续使用原路径及路径键。Android 定位器序列化到现有文本字段，`storage.sql` 和 `user_version` 保持原值。Android 同一授权重复导入使用相同的定位器。跨来源仅在系统映射到已有自有下载、且能找到其实际媒体记录时复用下载身份。其它来源保留独立记录和授权。Android 对导入的原始文件只提供移除记录；本应用创建的有效下载可以在明确确认后删除。删除正在播放的下载会取消相关会话。仅移除记录保留物理文件，SAF 释放前检查该定位器是否仍被索引引用。

## M2.E 验收

| 检查 | 结果 |
| --- | --- |
| Android 构建 | `aarch64-linux-android` 编译成功，使用 Gradle 生成 ARM64 APK。Windows 本机缺少符号链接权限，构建时将 Rust 动态库直接放入 Gradle JNI 输入目录。 |
| 普通 APK | `.runtime/ShiYin-M2-arm64-debug.apk`，65,075,038 字节（62.1 MiB），`com.musiccore.android`，仅 `arm64-v8a`，APK v2 签名与 M1 一致。SHA-256 为 `024e7d5a4b95edec6b9f5f0514c9c04fb4f7610efd2a1865770cb340c1b44e33`。 |
| REDMI 覆盖安装 | 普通 APK 已覆盖安装并冷启动。WebView IPC 确认系统为 Android，下载和本地曲库能力已启用。 |
| 发布恢复 | 用静音 AAC 与 FLAC 构造四个中断点。无 URI 的待发布行经标记找回并清理，半写入行退出后清理，已发布未登记的成品补写，已登记但日志仍在时重复恢复无重复记录。 |
| 正式成品优选与播放 | 同一合成 TrackIdentity 的 AAC、FLAC 同时存在，实际 Android `playbackOpen` 返回 `downloaded` 并选中 FLAC。并行请求返回正确首段、尾段和中段字节，HEAD 返回 200，越界返回 416。实际 WebView 的 HTMLAudioElement 静音播放、拖到 5 秒、暂停、继续、切换下一首均通过。 |
| 删除保护 | 删除测试音频时旧播放 URL 返回 410。另两条记录仅移除后，MediaStore 仍可查询对应文件。测试产物随后清理，手机已重新安装不含验收入口的普通 APK。 |
| Windows 原生 | Rust 离线 86 项通过，18 项预设忽略。Release 和 NSIS 构建通过。 |
| Web 与 Python | Web 89 项通过，类型检查和生产构建通过。Python 794 项通过，1 项跳过。`git diff --check` 通过。 |

Rust 的在线解析替身测试验证了本地命中时在线解析调用为零，真机合成样本确认了 `downloaded` 路由和回环字节内容。手机网络未被关闭，这轮没有独立采集手机 Rust 进程的上游解析与音频流计数。

已验证恢复与本地播放用的是合成音频。真实 Provider 下载、前台下载进度与运行中取消、普通播放器打开成品及发布前可见性仍待真机操作。还需验证系统选择器导入 MP3 和 FLAC、设备重启后持久授权及跨来源去重、断网后的完整产品交互、M1 同步歌词、V4 队列恢复和返回键。测试时手机屏幕休眠，设置 WebView 视口后仍未取得有效的 M2 界面截图。M2.A 的真机截图见前文。

验证证据保存在 `.runtime/m2-storage-probe/m2-phone.json`、`.runtime/m2-phone-delete.log`、`.runtime/m2-phone-smoke.log` 和 `.runtime/m2-windows-tests.log`。NSIS 产物位于 `app/src-tauri/target/release/bundle/nsis/拾音_0.1.0_x64-setup.exe`。
