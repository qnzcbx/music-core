type Bridge = {
  core: { invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> };
  event: { listen<T>(name: string, handler: (event: { payload: T }) => void): Promise<() => void> };
};

export const bridge = typeof window === 'undefined'
  ? undefined
  : (window as Window & { __TAURI__?: Bridge }).__TAURI__;
export const isNativeHost = !!bridge;
// 启动时先读取 Rust 宿主，窗口大小只负责响应式布局。
export let isDesktop = false;
export let isAndroid = false;
export let supportsLocalLibrary = false;
export let supportsDownloads = !isNativeHost;

export type NativePlatform = {
  os: string;
  window: string;
  mediaPort: number;
  downloads: boolean;
  localLibrary?: boolean;
  tray: boolean;
  desktopLyrics: boolean;
  recycle: boolean;
  mediaCache: boolean;
  hidden: boolean;
  lyricsVisible: boolean;
};

let platform: Promise<NativePlatform> | undefined;
export function nativePlatform() {
  if (!bridge) return Promise.reject(new Error('原生宿主不可用'));
  return platform ??= bridge.core.invoke<NativePlatform>('native_platform').then((state) => {
    isDesktop = ['windows', 'macos', 'linux'].includes(state.os);
    isAndroid = state.os === 'android';
    supportsDownloads = state.downloads === true;
    supportsLocalLibrary = state.localLibrary === true || (isDesktop && supportsDownloads);
    return state;
  }).catch((error) => {
    platform = undefined;
    throw error;
  });
}

export function readNativePlatform() {
  return bridge?.core.invoke<NativePlatform>('native_platform');
}
