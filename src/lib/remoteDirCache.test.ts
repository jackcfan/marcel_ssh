import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  clearRemoteHomeDir,
  loadRemoteHomeDir,
  RemoteDirCache,
} from './remoteDirCache';

const entry = (name: string) => ({
  name, is_dir: false, is_file: true, is_symlink: false, size: 0, mode: 0o644,
});

describe('RemoteDirCache', () => {
  afterEach(() => {
    clearRemoteHomeDir();
  });

  it('caches a listing within the TTL and refetches after it', async () => {
    let now = 1000;
    const listDir = vi.fn(async () => [entry('a')]);
    const cache = new RemoteDirCache({ listDir, now: () => now, ttlMs: 15_000 });
    await cache.get('s1', '/etc');
    await cache.get('s1', '/etc');
    expect(listDir).toHaveBeenCalledTimes(1);
    now += 15_001;
    await cache.get('s1', '/etc');
    expect(listDir).toHaveBeenCalledTimes(2);
  });

  it('dedupes concurrent requests for the same directory', async () => {
    let resolve!: (v: ReturnType<typeof entry>[]) => void;
    const listDir = vi.fn(() => new Promise<ReturnType<typeof entry>[]>((r) => { resolve = r; }));
    const cache = new RemoteDirCache({ listDir });
    const a = cache.get('s1', '/etc');
    const b = cache.get('s1', '/etc');
    resolve([entry('a')]);
    await expect(a).resolves.toHaveLength(1);
    await expect(b).resolves.toHaveLength(1);
    expect(listDir).toHaveBeenCalledTimes(1);
  });

  it('does not cache failures and lets the next call retry', async () => {
    const listDir = vi.fn()
      .mockRejectedValueOnce(new Error('permission denied'))
      .mockResolvedValueOnce([entry('ok')]);
    const cache = new RemoteDirCache({ listDir });
    await expect(cache.get('s1', '/root')).rejects.toThrow('permission denied');
    await expect(cache.get('s1', '/root')).resolves.toHaveLength(1);
    expect(cache.peek('s1', '/root')).toHaveLength(1);
  });

  it('evicts the least recently used entry beyond maxEntries', async () => {
    let now = 1;
    const listDir = vi.fn(async (_s: string, path: string) => [entry(path)]);
    const cache = new RemoteDirCache({ listDir, now: () => now++, maxEntries: 2 });
    await cache.get('s1', '/a');
    await cache.get('s1', '/b');
    cache.peek('s1', '/a');
    await cache.get('s1', '/c');
    expect(cache.peek('s1', '/b')).toBeNull();
    expect(cache.peek('s1', '/a')).not.toBeNull();
  });

  it('clearSession drops only that session', async () => {
    const listDir = vi.fn(async () => [entry('a')]);
    const cache = new RemoteDirCache({ listDir });
    await cache.get('s1', '/a');
    await cache.get('s2', '/a');
    cache.clearSession('s1');
    expect(cache.peek('s1', '/a')).toBeNull();
    expect(cache.peek('s2', '/a')).not.toBeNull();
  });
});

describe('loadRemoteHomeDir', () => {
  it('memoizes the home directory per session', async () => {
    const fetcher = vi.fn(async () => '/home/u');
    await expect(loadRemoteHomeDir('s1', fetcher)).resolves.toBe('/home/u');
    await expect(loadRemoteHomeDir('s1', fetcher)).resolves.toBe('/home/u');
    expect(fetcher).toHaveBeenCalledTimes(1);
  });

  it('resolves null on failure and retries next time', async () => {
    const fetcher = vi.fn()
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValueOnce('/home/u');
    await expect(loadRemoteHomeDir('s2', fetcher)).resolves.toBeNull();
    await expect(loadRemoteHomeDir('s2', fetcher)).resolves.toBe('/home/u');
    expect(fetcher).toHaveBeenCalledTimes(2);
  });
});
