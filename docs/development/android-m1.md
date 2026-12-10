# Task 38 · Android M1

```text
music-core/
├── app/
│   ├── scripts/                         Windows 打包工具准备
│   └── src-tauri/
│       ├── src/
│       │   ├── lib.rs                   共用 Tauri 入口
│       │   ├── main.rs                  Windows EXE 入口
│       │   └── platform/windows/        托盘、窗口、桌面歌词、回收站
│       ├── gen/android/                 Kotlin、Gradle、清单和 Android 资源
│       ├── capabilities/
│       ├── icons/
│       ├── resources/
│       ├── tauri.conf.json
│       ├── tauri.windows.conf.json
│       └── tauri.android.conf.json
├── web/                                 共用 Vue 界面
└── server/                              Python Web 后端
```

## 工程与运行链路

- Android 工程位于 `app/src-tauri/gen/android`。Windows 可执行文件和 Android 动态库共用 `music_core_lib::run`，使用现有 Vue 和 Rust Core。Android 应用 ID 为 `com.musiccore.android`，最低 SDK 24，编译和目标 SDK 37，仅构建 `arm64-v8a`。
- Windows 应用 ID 保持 `com.musiccore.desktop`。原有 Provider、播放会话、媒体传输、歌词、封面、数据库、下载业务、媒体校验和本地播放模块留在 `src/`。当前下载入口及文件系统集成仅为 Windows 启用。Android 专属实现集中在生成工程的 Activity 与配置文件中。
- Android 从应用私有数据目录打开 `music-core.sqlite3` 和 `media-cache`。SQLite 沿用现有八表结构。Vue 根据 Rust 返回的操作系统和能力启用原生 IPC、播放会话与封面缓存。Android 下载页可访问，下载、公共音乐库和桌面专属操作不可用。
- HTMLAudioElement 使用 Rust 返回的地址访问随机端口上的 Axum 服务。服务绑定 `127.0.0.1`，保留会话校验、HEAD、Range 和上游响应检查。打包页面维持 Tauri 的 `http://tauri.localhost` 协议，网络安全配置仅对 Tauri 页面、IPC 主机和 `127.0.0.1` 开放 HTTP。WebView 的 mixed content 模式沿用默认设置。[Tauri 移动入口](https://v2.tauri.app/start/migrate/from-tauri-1/#preparing-for-mobile) · [Android 网络安全配置](https://developer.android.com/privacy-and-security/security-config)
- Android Activity 将系统栏、屏幕切口和软键盘占用的区域从 WebView 可用空间扣除。页面沿用现有 Vue 移动布局、底部导航和播放器。

## 构建和设备验证

在 Windows 的独立 PowerShell 会话中使用已有工具链，从 `app/` 运行。

```powershell
$env:JAVA_HOME = 'C:\tool\Java\jdk-21.0.10'
$env:ANDROID_HOME = "$env:LOCALAPPDATA\Android\Sdk"
$env:NDK_HOME = "$env:ANDROID_HOME\ndk\28.2.13676358"
$env:Path = "$env:ANDROID_HOME\platform-tools;$env:JAVA_HOME\bin;$env:Path"
$adb = Join-Path $env:ANDROID_HOME 'platform-tools\adb.exe'
pnpm exec tauri android build --debug --apk --target aarch64 --ci
& $adb devices -l
```

若 Windows 会话无法创建符号链接，但 Tauri CLI 已编译 Rust 动态库，可从 `app/` 把本次动态库复制到 Gradle 的 JNI 输入，再生成调试 APK。

```powershell
$androidProject = 'src-tauri/gen/android'
$jni = New-Item -ItemType Directory -Force "$androidProject/app/src/main/jniLibs/arm64-v8a"
Copy-Item -LiteralPath 'src-tauri/target/aarch64-linux-android/debug/libmusic_core_lib.so' -Destination $jni.FullName -Force
Push-Location $androidProject
try {
    .\gradlew.bat :app:assembleArm64Debug -x :app:rustBuildArm64Debug
} finally {
    Pop-Location
}
```

本机 Tauri CLI 2.12.4 完成 ARM64 Rust 编译后，在 JNI 符号链接处因 Windows 权限停止。本次使用上述 Gradle 流程打包。Gradle 9.7.1、AGP 9.3.1、JDK 21.0.10、NDK 28.2.13676358 和 Build-Tools 36.0.0 用于本次构建。Tauri Android 库的编译 SDK 与应用统一为已安装的 37.0，Gradle 从项目配置关闭 SDK 自动下载。[Android SDK 配置](https://developer.android.com/studio/intro/update)

真机连接并授权后，先确认 `ro.product.cpu.abi` 为 `arm64-v8a`，再通过 USB 反向转发运行开发模式。开发模式结束后移除该转发，安装打包 APK，测试冷启动和独立运行。

```powershell
& $adb shell getprop ro.product.cpu.abi
& $adb shell getprop ro.build.version.sdk
& $adb reverse tcp:5174 tcp:5174
pnpm exec tauri android dev --host 127.0.0.1 --no-watch
& $adb reverse --remove tcp:5174
```

## Windows 回归

| 检查 | 实际结果 |
| --- | --- |
| Web 全量测试 | 89 项通过。包含 Android 宿主识别和播放 IPC 会话回归。 |
| Web 类型检查及生产构建 | 通过。 |
| Python 全量测试 | 迁移后 794 项通过，1 项跳过。首轮有一项转码重试测试在检查 `.part` 清理时失败，单独重跑和两轮全量复跑均通过。 |
| Rust Windows 全量离线测试 | 84 项通过，18 项按现有配置忽略。包含 Axum HEAD、Range、206 和会话关闭，以及本地曲库、回收站和转码回归。 |
| Windows Tauri 开发模式 | 从 `app/` 启动并打开响应正常的「拾音」窗口，Vite 返回 HTTP 200。验证完成后结束本次启动的开发进程。 |
| Windows Release 和 NSIS | `pnpm --dir app exec tauri build --bundles nsis --ci` 通过。安装包位于 `app/src-tauri/target/release/bundle/nsis/拾音_0.1.0_x64-setup.exe`。 |
| CI 与路径 | 核对 GitHub Actions 工作目录、锁文件、Rust 测试路径、打包命令和现行文档。 |
| Git diff --check | 通过。 |

## Android 首版打包结果

| 项目 | 实际结果 |
| --- | --- |
| 调试 APK | 首版归档在 `.runtime/m1-first-app-arm64-debug.apk`。 |
| 大小 | 208,362,510 字节，约 198.7 MiB。 |
| 包标识和 SDK | `com.musiccore.android`，版本 0.1.0，编译 SDK 37，目标 SDK 37，最低 SDK 24。 |
| ABI 与资源 | 仅 `arm64-v8a`，APK 内的 Rust 动态库与本次带正式前端资源的编译产物 SHA-256 一致。包内无 Windows FFmpeg，也未声明广泛的外部存储权限。 |
| 签名 | Android Debug 证书，APK v2 签名验证通过。 |
| APK SHA-256 | `3497a758843db0c6927e53b034f890db173add964a370a70a8248e326f43b349` |

首次 Gradle 配置时，Tauri 依赖的编译 SDK 36 触发了 SDK 自动下载，构建在安装完成前停止。验证时 SDK 中只有 37.0 平台含有 `android.jar`。依赖下载超时时，通过本次会话的 Gradle 初始化参数使用 Maven 镜像，仓库中的 Gradle 源配置沿用官方仓库。

## REDMI K80 Pro 真机

SDK ADB 35.0.2 已识别并连接设备。设备型号为 24122RKC7C，Android 16、API 36、`arm64-v8a`，WebView 为 157.0.8103.50。APK 已复制到手机 `Download/ShiYin-M1-arm64-3497a758.apk`，设备上计算的 SHA-256 与电脑产物匹配。

首次 USB 安装返回 `INSTALL_FAILED_USER_RESTRICTED`。用户随后在手机上手动安装，实测四个音乐来源均可在线播放，播放进度可正常拖动。歌词、队列恢复和返回键仍待验收。

真机试用反馈墨息的画布字形回退。墨息组件优先使用「志莽行书」，原 APK 未包含该字体。现将完整字体以 WOFF2 随应用打包，并保留 SIL OFL 许可。只有使用墨息时才请求字体资源。[志莽行书上游](https://github.com/google/fonts/tree/main/ofl/zhimangxing)

更新前在 REDMI 的实际 WebView 内使用该 WOFF2 字体绘制中文，确认字体可加载，且 Canvas 字形与系统回退字体不同。Web 89 项测试通过，类型检查及生产构建通过。

更新包在 `app/src-tauri/gen/android/app/build/outputs/apk/arm64/debug/app-arm64-debug.apk`，大小 54,431,710 字节，约 51.9 MiB。打包副本移除了原生库的调试信息，电脑上仍保留完整动态库。更新包继续使用首版的 Android Debug 证书，内含字体和许可。已复制到手机 `Download/ShiYin-M1-InkFont-dbf59a9b.apk` 并核对 SHA-256。更新包从手机文件管理覆盖安装后的墨息界面仍待确认。
