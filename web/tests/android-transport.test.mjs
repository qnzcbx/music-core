import test from 'node:test';
import assert from 'node:assert/strict';

test('Android 使用原生播放会话并关闭桌面及下载能力', async () => {
  const calls = [];
  const mediaPort = 43210;
  const playbackId = '0123456789abcdef0123456789abcdef';
  const identity = { providerId: 'kuwo', platformId: '123' };
  const streamUrl = `http://127.0.0.1:${mediaPort}/api/playback/${playbackId}/stream`;
  globalThis.window = {
    __TAURI__: {
      core: {
        async invoke(command, args) {
          if (command === 'native_platform') return { os: 'android', mediaPort, downloads: false };
          assert.equal(command, 'core_request');
          calls.push(args.request);
          if (args.request.op === 'playbackOpen') {
            return { playbackId, identity, streamUrl, expiresInSeconds: 120 };
          }
        },
      },
    },
  };

  try {
    const platform = await import('../src/platform/native.ts');
    await platform.nativePlatform();
    assert.equal(platform.isNativeHost, true);
    assert.equal(platform.isDesktop, false);
    assert.equal(platform.supportsDownloads, false);

    const { playbackOperations } = await import('../src/api/playback.ts');
    assert.equal((await playbackOperations.open(identity)).streamUrl, streamUrl);
    await playbackOperations.renew(playbackId);
    await playbackOperations.close(playbackId);
    assert.deepEqual(calls, [
      { op: 'playbackOpen', payload: { identity } },
      { op: 'playbackRenew', payload: { playbackId } },
      { op: 'playbackClose', payload: { playbackId } },
    ]);
  } finally {
    delete globalThis.window;
  }
});
