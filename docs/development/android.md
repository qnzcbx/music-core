# 拾音 Android 移动版

拾音 Android 版与 Windows 版共用 Vue 界面和 Rust 核心。APK 已内置界面，安装后可以直接打开。只有从源码运行开发模式时才需要电脑上的 Vite，原生搜索和播放由手机里的 Rust 核心处理。

## 直接安装 APK

本项目打包目标为 `arm64-v8a`，最低支持 Android 7（API 24）。有 APK 时，把它复制到手机「下载」目录，打开文件管理器点 APK 安装。覆盖安装需要使用同一应用 ID `com.musiccore.android` 和同一签名。若手机提示签名不一致，先核对签名，避免因卸载丢失应用内的曲库索引和设置。

Android 10 及以上可把支持下载的歌曲保存到 `Music/拾音/`。在「本地歌曲」里可以用系统文件选择器导入受支持的音频。

## 准备开发环境

- 安装 Node.js 22、pnpm、Rust stable MSVC 工具链，以及 Microsoft C++ Build Tools 的「使用 C++ 的桌面开发」工作负载。本机使用 pnpm 11.1.2。其余项目通用工具版本见[开发环境说明](./setup.md#工具版本)。
- 在 Android Studio 的 SDK Manager 安装 Android SDK Platform 37、Platform-Tools、Command-line Tools、Build-Tools 36.0.0 及 NDK 28.2.13676358。本项目使用 Gradle Wrapper，首次构建会下载 Gradle 和依赖。安装步骤见 [Tauri Android 前置条件](https://v2.tauri.app/start/prerequisites/#android)。
- 准备 JDK 21。本机已安装在 `C:\tool\Java\jdk-21.0.10`。若 SDK 或 JDK 装在其他路径，修改下面的变量。

在仓库根目录打开 PowerShell，执行以下命令。环境变量仅对当前终端生效，另开终端时需重新设置。

```powershell
Set-Location 'C:\Code_Home\2_projects\music-core'

$env:JAVA_HOME = 'C:\tool\Java\jdk-21.0.10'
$env:ANDROID_HOME = Join-Path $env:LOCALAPPDATA 'Android\Sdk'
$env:NDK_HOME = Join-Path $env:ANDROID_HOME 'ndk\28.2.13676358'
$env:Path = "$env:ANDROID_HOME\platform-tools;$env:JAVA_HOME\bin;$env:Path"
$adb = Join-Path $env:ANDROID_HOME 'platform-tools\adb.exe'

rustup target add aarch64-linux-android
pnpm --dir web install --frozen-lockfile
pnpm --dir app install --frozen-lockfile
```

Android 工程已位于 `app/src-tauri/gen/android/`，准备好工具后可直接构建。

### 在 Git Bash 中打包

Git Bash 也能运行 Tauri 构建。若当前终端还未设置 Android 工具链，在仓库根目录执行下列命令。首次使用时，先完成上面的 Rust 目标和 pnpm 依赖安装。

```bash
export JAVA_HOME="$(cygpath -w /c/tool/Java/jdk-21.0.10)"
export ANDROID_HOME="$(cygpath -w "$LOCALAPPDATA/Android/Sdk")"
export NDK_HOME="$(cygpath -w "$LOCALAPPDATA/Android/Sdk/ndk/28.2.13676358")"
export PATH="$(cygpath -u "$ANDROID_HOME")/platform-tools:$(cygpath -u "$JAVA_HOME")/bin:$PATH"

pnpm --dir app exec tauri android build --debug --apk --target aarch64 --ci
```

如果提示 `Command "tauri" not found`，从仓库根目录运行 `pnpm --dir app exec tauri --version` 检查本地 CLI。若这条命令能打印版本，但 Gradle 的 `rustBuildArm64Debug` 仍在 `app/src-tauri` 报错，检查工作区的 `BuildTask.kt` 是否已改为从 `app` 调用 `pnpm exec tauri`。

## 用 USB 连接真机运行

手机开启 USB 调试，用数据线连接电脑，解锁并接受手机上的授权提示。以下命令以连接一台 ARM64 手机为例。

```powershell
& $adb devices -l
& $adb shell getprop ro.product.cpu.abi
```

设备状态应为 `device`，ABI 应为 `arm64-v8a`。如果显示 `unauthorized`，在手机上确认调试授权。若显示 `offline` 或列表为空，重新插拔数据线，再检查连接。

```powershell
& $adb reverse tcp:5174 tcp:5174
if ($LASTEXITCODE -ne 0) { throw 'USB 端口转发失败，请先检查 ADB 连接' }
try {
    pnpm --dir app exec tauri android dev --host 127.0.0.1 --no-watch
} finally {
    & $adb reverse --remove tcp:5174
}
```

Tauri 会启动 Vite 并在手机上打开开发版。保持终端运行，手机通过 USB 反向转发访问电脑上的 5174 端口。若 Vite 提示端口被占用，先关闭占用该端口的开发进程。改动 Rust 或 Kotlin 后，重新运行开发命令。若 Windows 拒绝创建 JNI 符号链接，可启用开发者模式后重试，或按下面的方式打包后安装到手机。

## 构建并安装调试 APK

完成环境准备后，从仓库根目录执行。构建会先生成 Vue 前端，再编译 ARM64 原生库并打包。

```powershell
pnpm --dir app exec tauri android build --debug --apk --target aarch64 --ci
```

这条 Tauri 命令输出 `app/src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk`。指定 `--target aarch64` 后，包内 ABI 为 `arm64-v8a`。若使用下面的 Gradle 备用流程，输出为 `app/src-tauri/gen/android/app/build/outputs/apk/arm64/debug/app-arm64-debug.apk`。

### Windows 无法创建 JNI 符号链接时

若上一步已完成 ARM64 Rust 编译，随后在创建 `jniLibs` 符号链接时提示 `SeCreateSymbolicLinkPrivilege`，用**本次编译生成**的 `.so` 继续打包。以下命令只对打包副本去除调试符号，便于减小 APK 体积。

```powershell
$androidProject = 'app/src-tauri/gen/android'
$jni = New-Item -ItemType Directory -Force "$androidProject/app/src/main/jniLibs/arm64-v8a"
$library = 'app/src-tauri/target/aarch64-linux-android/debug/libmusic_core_lib.so'
$strip = Join-Path $env:NDK_HOME 'toolchains/llvm/prebuilt/windows-x86_64/bin/llvm-strip.exe'
& $strip --strip-debug -o (Join-Path $jni.FullName 'libmusic_core_lib.so') $library
if ($LASTEXITCODE -ne 0) { throw '准备 ARM64 动态库失败' }

Push-Location $androidProject
try {
    .\gradlew.bat :app:assembleArm64Debug -x :app:rustBuildArm64Debug
    if ($LASTEXITCODE -ne 0) { throw 'Gradle 打包失败' }
} finally {
    Pop-Location
}
```

如果本机的 Gradle 依赖已按 M1 验收流程缓存，遇到下载超时时，可将上面的 Gradle 命令替换为 `.\gradlew.bat -I ..\..\..\..\.runtime\m1-maven-mirrors.init.gradle :app:assembleArm64Debug -x :app:rustBuildArm64Debug --offline`。先确认 `.runtime/m1-maven-mirrors.init.gradle` 存在，再使用这条本机备用命令。

### 安装、手动更新和看日志

回到仓库根目录，安装成功后可直接启动拾音。

```powershell
$apk = 'app/src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk'
# 若使用 Gradle 备用流程，将上面的路径改为 arm64/debug/app-arm64-debug.apk。
& $adb install -r $apk
if ($LASTEXITCODE -ne 0) { throw '安装失败，请检查设备状态或按下文手动安装' }
& $adb shell am start -W -n com.musiccore.android/.MainActivity
```

如果 USB 安装被 HyperOS 拦截，复制到手机下载目录后，从文件管理器点开安装。先核对文件名，确保打开刚构建的版本。

```powershell
& $adb push $apk /sdcard/Download/ShiYin-arm64-debug.apk
```

需要看拾音运行日志时，先启动应用，再执行以下命令。按 `Ctrl+C` 停止看日志。

```powershell
$appProcess = ([string](& $adb shell pidof -s com.musiccore.android)).Trim()
if ($appProcess) { & $adb logcat --pid=$appProcess }
```

实测记录另见 [Android M1](./android-m1.md) 和 [Android M2](./android-m2.md)。
