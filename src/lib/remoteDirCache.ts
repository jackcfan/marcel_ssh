/**
 * 远端目录列举的短期缓存（Agent @ 文件补全用）。
 *
 * 补全面板每次按键都可能对着同一个目录反复列举，每次都要在远端执行命令；这里按
 * `sessionId + path` 缓存 15 秒、最多 50 个目录，并发请求共享同一个在途
 * Promise。列举失败不缓存——下次调用会重试，权限问题不会在 TTL 内被掩盖。
 */

import { remoteListDirForCompletion } from '@/lib/tauri';
import type { RemotePathEntry } from '@/lib/types';

const DEFAULT_TTL_MS = 15_000;
const DEFAULT_MAX_ENTRIES = 50;

interface CacheEntry {
  entries: RemotePathEntry[];
  loadedAt: number;
  lastUsed: number;
}

export interface RemoteDirCacheOptions {
  /** 实际列举目录的函数（测试可注入）。 */
  listDir: (sessionId: string, path: string) => Promise<RemotePathEntry[]>;
  /** 时钟（测试可注入），默认 `Date.now`。 */
  now?: () => number;
  /** 缓存有效期，默认 15 秒。 */
  ttlMs?: number;
  /** 最多缓存的目录数，超出按 LRU 淘汰，默认 50。 */
  maxEntries?: number;
}

function keyOf(sessionId: string, path: string): string {
  return `${sessionId}\u0000${path}`;
}

export class RemoteDirCache {
  private readonly listDir: RemoteDirCacheOptions['listDir'];
  private readonly now: () => number;
  private readonly ttlMs: number;
  private readonly maxEntries: number;
  private readonly cache = new Map<string, CacheEntry>();
  private readonly inFlight = new Map<string, Promise<RemotePathEntry[]>>();

  constructor(options: RemoteDirCacheOptions) {
    this.listDir = options.listDir;
    this.now = options.now ?? Date.now;
    this.ttlMs = options.ttlMs ?? DEFAULT_TTL_MS;
    this.maxEntries = options.maxEntries ?? DEFAULT_MAX_ENTRIES;
  }

  /**
   * 取缓存中的列举结果；命中的同时刷新 LRU 时间。过期或不存在返回 null。
   * 不触发网络请求。
   */
  peek(sessionId: string, path: string): RemotePathEntry[] | null {
    const key = keyOf(sessionId, path);
    const entry = this.cache.get(key);
    if (!entry) return null;
    const at = this.now();
    if (at - entry.loadedAt > this.ttlMs) {
      this.cache.delete(key);
      return null;
    }
    entry.lastUsed = at;
    return entry.entries;
  }

  /** 取列举结果：命中直接返回，否则共享在途请求或发起新的列举。 */
  get(sessionId: string, path: string): Promise<RemotePathEntry[]> {
    const cached = this.peek(sessionId, path);
    if (cached) return Promise.resolve(cached);

    const key = keyOf(sessionId, path);
    const pending = this.inFlight.get(key);
    if (pending) return pending;

    let request: Promise<RemotePathEntry[]>;
    try {
      // 同步发起，确保并发调用能在同一微任务内看到这个在途项。
      request = Promise.resolve(this.listDir(sessionId, path));
    } catch (error) {
      return Promise.reject(error);
    }

    const promise = request.then(
      (entries) => {
        this.store(key, entries);
        this.inFlight.delete(key);
        return entries;
      },
      (error: unknown) => {
        // 失败不缓存，删掉在途项让下次调用重试。
        this.inFlight.delete(key);
        throw error;
      },
    );
    this.inFlight.set(key, promise);
    return promise;
  }

  /** 丢弃某个会话的全部缓存（连接关闭 / 目录被本端修改时）。 */
  clearSession(sessionId: string): void {
    const prefix = `${sessionId}\u0000`;
    for (const key of this.cache.keys()) {
      if (key.startsWith(prefix)) this.cache.delete(key);
    }
  }

  /** 丢弃全部缓存。 */
  clear(): void {
    this.cache.clear();
    this.inFlight.clear();
  }

  private store(key: string, entries: RemotePathEntry[]): void {
    const at = this.now();
    this.cache.set(key, { entries, loadedAt: at, lastUsed: at });
    this.evictOverflow();
  }

  private evictOverflow(): void {
    while (this.cache.size > this.maxEntries) {
      let oldestKey: string | null = null;
      let oldestUsed = Infinity;
      for (const [key, entry] of this.cache) {
        if (entry.lastUsed < oldestUsed) {
          oldestUsed = entry.lastUsed;
          oldestKey = key;
        }
      }
      if (oldestKey === null) return;
      this.cache.delete(oldestKey);
    }
  }
}

/** 以 shell 视角列举远端目录的共享缓存实例（不走 SFTP，见后端 path_complete）。 */
export const remoteDirCache = new RemoteDirCache({ listDir: remoteListDirForCompletion });
