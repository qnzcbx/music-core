import { computed, reactive, ref, watch } from 'vue';
import type { PlayableQueueEntry, PlayableSong } from '../types/music.ts';
import { isLocalSong } from '../types/music.ts';
import { isTrackIdentity, queueEntryFrom } from '../utils/player-queue.ts';
import { createQueueNavigation, type PlaybackMode, type QueueStep } from './queue-navigation.ts';
import { decodePlayer, encodePlayer, MAX_QUEUE } from './player-persistence.ts';

/** 只管理稳定歌曲和导航；媒体生命周期仍由已有播放器负责。 */
export function useQueue(
  open: (song: PlayableSong) => Promise<void>,
  stop: () => Promise<void>,
  successful: () => boolean,
  random = Math.random,
  storage: Pick<Storage, 'getItem' | 'setItem'> | undefined = undefined,
) {
  const entries = ref<PlayableQueueEntry[]>([]),
    current = ref<string | null>(null),
    navigation = reactive(createQueueNavigation(random));
  const position = ref(0);
  const storageKey = 'music-core.queue.v1';
  try {
    const saved = decodePlayer(storage?.getItem(storageKey) ?? null);
    if (saved.kind === 'valid') {
      position.value = saved.value.position;
      entries.value = saved.value.queue;
      current.value = saved.value.currentQueueKey;
      Object.assign(navigation, saved.value.navigation);
      navigation.knownKeys = entries.value.map((e) => e.key);
      navigation.sync(navigation.knownKeys, current.value);
    }
  } catch {
    /* 存储不可用时保留本次页面队列。 */
  }
  let entrySequence = 0;
  const songKey = (song: PlayableSong): string =>
    isLocalSong(song) ? JSON.stringify(['local', song.fileId]) : queueEntryFrom(song).key;
  const entrySongKey = (entry: PlayableQueueEntry): string =>
    'kind' in entry
      ? JSON.stringify(['local', entry.fileId])
      : JSON.stringify([entry.track.providerId, entry.track.platformId]);
  function nextUniqueKey(existingKeys: Set<string>): string {
    const rand =
      typeof globalThis.crypto?.randomUUID === 'function'
        ? () => `q:${globalThis.crypto.randomUUID()}`
        : () => `q:${Date.now().toString(36)}-${(++entrySequence).toString(36)}`;
    let candidate = rand();
    while (existingKeys.has(candidate)) candidate = `q:${Date.now().toString(36)}-${(++entrySequence).toString(36)}`;
    return candidate;
  }
  const entryFrom = (song: PlayableSong, key?: string): PlayableQueueEntry =>
    isLocalSong(song)
      ? {
          key: key ?? JSON.stringify(['local', song.fileId]),
          kind: 'local',
          fileId: song.fileId,
          metadata: {
            title: song.title,
            artist: song.artist,
            album: song.album,
            cover: song.cover,
            durationSeconds: song.duration,
          },
        }
      : { ...queueEntryFrom(song), ...(key ? { key } : {}) };
  const keys = () => entries.value.map((e) => e.key);
  function sync() {
    navigation.sync(keys(), current.value);
  }
  function add(song: PlayableSong) {
    const entry = entryFrom(song),
      stable = entrySongKey(entry),
      held = entries.value.find((e) => entrySongKey(e) === stable);
    if (held) {
      held.metadata = entry.metadata;
      return held;
    }
    if (entries.value.length >= MAX_QUEUE) return;
    entries.value.push(entry);
    sync();
    return entry;
  }
  function row(entry: PlayableQueueEntry): PlayableSong {
    if ('kind' in entry)
      return {
        kind: 'local',
        fileId: entry.fileId,
        id: entry.key,
        title: entry.metadata.title,
        artist: entry.metadata.artist,
        album: entry.metadata.album,
        cover: entry.metadata.cover,
        duration: entry.metadata.durationSeconds,
      };
    return {
      identity: entry.track,
      id: entry.key,
      title: entry.metadata.title,
      artist: entry.metadata.artist,
      album: entry.metadata.album,
      duration: entry.metadata.durationSeconds,
      cover: entry.metadata.cover,
    };
  }
  async function choose(entry: PlayableQueueEntry, step?: QueueStep) {
    current.value = entry.key;
    sync();
    await open(row(entry));
    if (
      current.value === entry.key &&
      entries.value.some((e) => e.key === entry.key) &&
      successful()
    )
      navigation.visit(entry.key, step?.historyIndex);
  }
  async function select(song: PlayableSong) {
    const entry = add(song);
    if (entry) await choose(entry);
  }
  function hasPlayableIdentity(song: PlayableSong) {
    return isLocalSong(song) ? /^[a-f0-9]{64}$/.test(song.fileId) : isTrackIdentity(song.identity);
  }
  function playNext(song: PlayableSong) {
    if (!hasPlayableIdentity(song)) return false;
    const currentIndex =
      current.value !== null ? entries.value.findIndex((item) => item.key === current.value) : -1;
    const hasCurrent = currentIndex >= 0;
    persistence.pause();
    let opening: Promise<void> | undefined;
    try {
      if (!hasCurrent) {
        // 队列为空或无当前条目时：复用已有条目或新增，并立即开始播放，不残留手动待播标记。
        const entry = add(song);
        if (!entry) return false;
        navigation.upNextKeys = navigation.upNextKeys.filter((item) => item !== entry.key);
        opening = choose(entry);
      } else {
        // 已有当前条目时：保留原条目，新建独立 QueueEntryId 插入当前条目正后方并置顶手动待播。
        if (entries.value.length >= MAX_QUEUE) return false;
        const usedKeys = new Set(entries.value.map((item) => item.key));
        const entry = entryFrom(song, nextUniqueKey(usedKeys));
        entries.value.splice(currentIndex + 1, 0, entry);
        sync();
        navigation.upNextKeys = [entry.key, ...navigation.upNextKeys.filter((item) => item !== entry.key)];
      }
    } finally {
      persistence.resume();
    }
    persistSnapshot();
    if (opening) void opening.catch(() => {});
    return true;
  }
  async function playAll(songs: readonly PlayableSong[]) {
    const pendingKeys = new Set(navigation.upNextKeys);
    const existingBySong = new Map<string, PlayableQueueEntry>();
    for (const entry of entries.value) {
      const stable = entrySongKey(entry);
      const held = existingBySong.get(stable);
      if (!held || (pendingKeys.has(held.key) && !pendingKeys.has(entry.key))) {
        existingBySong.set(stable, entry);
      }
    }
    const batch = new Map<string, PlayableQueueEntry>();
    const skippedKeys = new Set<string>();
    let totalCount = entries.value.length;
    for (const song of songs) {
      if (!hasPlayableIdentity(song)) continue;
      const stable = songKey(song);
      if (batch.has(stable)) continue;
      const held = existingBySong.get(stable);
      if (held) {
        held.metadata = entryFrom(song).metadata;
        batch.set(stable, held);
        continue;
      }
      if (totalCount >= MAX_QUEUE) {
        skippedKeys.add(stable);
        continue;
      }
      const usedKeys = new Set([
        ...entries.value.map((item) => item.key),
        ...[...batch.values()].map((item) => item.key),
      ]);
      const freshKey = usedKeys.has(stable) ? nextUniqueKey(usedKeys) : stable;
      const entry = entryFrom(song, freshKey);
      batch.set(stable, entry);
      totalCount++;
    }
    const skipped = skippedKeys.size;
    const batchEntries = [...batch.values()];
    const first = batchEntries[0];
    if (!first) return { skipped };
    const batchKeySet = new Set(batchEntries.map((item) => item.key));
    const byKey = new Map(entries.value.map((entry) => [entry.key, entry]));
    const pending = navigation.upNextKeys.flatMap((key) => {
      const entry = byKey.get(key);
      return entry && key !== first.key ? [entry] : [];
    });
    const preserved = entries.value.filter(
      (entry) => !batchKeySet.has(entry.key) && !pendingKeys.has(entry.key),
    );
    let opening: Promise<void>;
    persistence.pause();
    try {
      // 把手动待播放在首曲之后，依次播完后从批量队列继续。
      entries.value = [
        first,
        ...pending,
        ...batchEntries.slice(1).filter((entry) => !pendingKeys.has(entry.key)),
        ...preserved,
      ];
      navigation.upNextKeys = pending.map((entry) => entry.key);
      sync();
      opening = choose(first);
    } finally {
      persistence.resume();
    }
    persistSnapshot();
    await opening;
    return { skipped };
  }
  async function advance(ended = false) {
    const step = navigation.next(keys(), current.value, ended);
    if (!step) return;
    const entry = entries.value.find((e) => e.key === step.key);
    if (entry) await choose(entry, step);
  }
  async function previous() {
    const step = navigation.previous(current.value),
      entry = entries.value.find((e) => e.key === step?.key);
    if (step && entry) await choose(entry, step);
  }
  async function remove(key: string) {
    entries.value = entries.value.filter((e) => e.key !== key);
    if (current.value === key) {
      current.value = null;
      await stop();
    }
    sync();
  }
  function hasSong(song: PlayableSong) {
    if (!hasPlayableIdentity(song)) return false;
    const stable = songKey(song);
    return entries.value.some((e) => entrySongKey(e) === stable);
  }
  async function removeSong(song: PlayableSong) {
    if (!hasPlayableIdentity(song)) return;
    const stable = songKey(song);
    const matchingKeys = new Set(entries.value.filter((e) => entrySongKey(e) === stable).map((e) => e.key));
    if (!matchingKeys.size) return;
    entries.value = entries.value.filter((e) => !matchingKeys.has(e.key));
    if (current.value && matchingKeys.has(current.value)) {
      current.value = null;
      await stop();
    }
    sync();
  }
  async function removeLocal(fileId: string) {
    const matchingKeys = new Set(
      entries.value.filter((e) => 'kind' in e && e.fileId === fileId).map((e) => e.key),
    );
    if (!matchingKeys.size) return;
    entries.value = entries.value.filter((e) => !matchingKeys.has(e.key));
    if (current.value && matchingKeys.has(current.value)) {
      current.value = null;
      await stop();
    }
    sync();
  }
  function clearPending() {
    entries.value = entries.value.filter((e) => e.key === current.value);
    sync();
  }
  async function clear() {
    entries.value = [];
    current.value = null;
    navigation.reset();
    await stop();
  }
  function setMode(mode: PlaybackMode) {
    navigation.setMode(mode, keys(), current.value);
  }
  watch(
    current,
    () => {
      position.value = 0;
    },
    { flush: 'sync' },
  );
  function persistSnapshot() {
    try {
      storage?.setItem(
        storageKey,
        encodePlayer({
          queue: entries.value,
          currentQueueKey: current.value,
          navigation,
          position: position.value,
        }),
      );
    } catch {
      /* 不因配额或隐私模式中断播放。 */
    }
  }
  const persistence = watch(
    [entries, current, navigation, position],
    persistSnapshot,
    { deep: true, flush: 'sync' },
  );
  return {
    entries,
    current,
    navigation,
    position,
    currentSong: computed(() => {
      const entry = entries.value.find((e) => e.key === current.value);
      return entry ? row(entry) : null;
    }),
    add,
    select,
    playNext,
    playAll,
    choose,
    remove,
    hasSong,
    removeSong,
    removeLocal,
    clearPending,
    clear,
    setMode,
    next: () => advance(false),
    advance,
    previous,
    hasNext: computed(() => !!navigation.preview(keys(), current.value, false)),
    hasPrevious: computed(() => !!navigation.previous(current.value)),
    full: computed(() => entries.value.length >= MAX_QUEUE),
    key: (song: PlayableSong) => songKey(song),
  };
}
