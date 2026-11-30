import { exists, writeTextFile } from '@tauri-apps/plugin-fs';
import { message, save } from '@tauri-apps/plugin-dialog';
import { AnsiStripper } from '@/lib/ansiStrip';

export type TerminalLogStatus = 'idle' | 'logging' | 'paused';

export interface TerminalLogState {
  status: TerminalLogStatus;
  path: string | null;
  lastError: string | null;
}

export interface TerminalSessionLogService {
  start(sessionId: string, suggestedName: string): Promise<boolean>;
  stop(sessionId: string): Promise<void>;
  pause(sessionId: string): void;
  resume(sessionId: string): void;
  append(sessionId: string, text: string): void;
  dispose(sessionId: string): Promise<void>;
  flushAll(): Promise<void>;
  getState(sessionId: string): TerminalLogState;
  subscribe(listener: (sessionId: string, state: TerminalLogState) => void): () => void;
}

const FLUSH_DELAY_MS = 200;
const FLUSH_BYTES = 32 * 1024;

const EMPTY_STATE: TerminalLogState = { status: 'idle', path: null, lastError: null };

interface SessionLogRecord {
  status: TerminalLogStatus;
  path: string | null;
  lastError: string | null;
  stripper: AnsiStripper;
  buffer: string;
  timer: ReturnType<typeof setTimeout> | null;
  /** 串行追加链：保证多次刷新按到达顺序落盘。 */
  chain: Promise<void>;
}

const pad2 = (value: number) => String(value).padStart(2, '0');

/** 默认日志文件名：`标题_yyyyMMdd_HHmmss.log`，标题里的非法路径字符替换为 `_`。 */
export function buildLogFileName(title: string, now: Date): string {
  const safe = title
    .trim()
    .replace(/[\\/:*?"<>|]/g, '_')
    .replace(/[\x00-\x1f\x7f]/g, '_')
    .replace(/_+/g, '_')
    .replace(/^_+|_+$/g, '');
  const base = safe || 'session';
  const date = `${now.getFullYear()}${pad2(now.getMonth() + 1)}${pad2(now.getDate())}`;
  const time = `${pad2(now.getHours())}${pad2(now.getMinutes())}${pad2(now.getSeconds())}`;
  return `${base}_${date}_${time}.log`;
}

export function createTerminalSessionLog(): TerminalSessionLogService {
  const records = new Map<string, SessionLogRecord>();
  const listeners = new Set<(sessionId: string, state: TerminalLogState) => void>();

  const snapshot = (record: SessionLogRecord): TerminalLogState => ({
    status: record.status,
    path: record.path,
    lastError: record.lastError,
  });

  const notify = (sessionId: string, record: SessionLogRecord) => {
    if (records.get(sessionId) !== record) return;
    const state = snapshot(record);
    for (const listener of listeners) listener(sessionId, state);
  };

  const handleWriteError = (sessionId: string, record: SessionLogRecord, err: unknown) => {
    if (records.get(sessionId) !== record || record.lastError !== null) return;
    if (record.timer !== null) {
      clearTimeout(record.timer);
      record.timer = null;
    }
    record.buffer = '';
    record.status = 'idle';
    record.lastError = String(err);
    notify(sessionId, record);
    void message(`日志写入失败：${String(err)}`, { title: '日志' }).catch(() => {});
  };

  const flushNow = (sessionId: string, record: SessionLogRecord) => {
    if (record.timer !== null) {
      clearTimeout(record.timer);
      record.timer = null;
    }
    const chunk = record.buffer;
    record.buffer = '';
    const path = record.path;
    if (!chunk || !path) return;
    record.chain = record.chain
      .then(() => writeTextFile(path, chunk, { append: true }))
      .catch((err) => handleWriteError(sessionId, record, err));
  };

  const start: TerminalSessionLogService['start'] = async (sessionId, suggestedName) => {
    const current = records.get(sessionId);
    if (current && current.status !== 'idle') return false;

    const path = await save({
      title: '启动日志',
      defaultPath: suggestedName,
      filters: [{ name: '日志文件', extensions: ['log'] }],
    });
    if (!path) return false;

    let existsBefore = false;
    try {
      existsBefore = await exists(path);
    } catch {
      existsBefore = false;
    }

    try {
      // 用户已在保存框确认过覆盖：已存在文件清空后追加，新文件创建后追加。
      await writeTextFile(path, '', { append: !existsBefore });
    } catch (err) {
      void message(`无法写入日志文件：${String(err)}`, { title: '日志' }).catch(() => {});
      return false;
    }

    const record: SessionLogRecord = {
      status: 'logging',
      path,
      lastError: null,
      stripper: new AnsiStripper(),
      buffer: '',
      timer: null,
      chain: Promise.resolve(),
    };
    records.set(sessionId, record);
    notify(sessionId, record);
    return true;
  };

  const append: TerminalSessionLogService['append'] = (sessionId, text) => {
    const record = records.get(sessionId);
    if (!record || record.status !== 'logging') return;
    const plain = record.stripper.push(text);
    if (!plain) return;
    record.buffer += plain;
    if (record.buffer.length >= FLUSH_BYTES) {
      flushNow(sessionId, record);
    } else if (record.timer === null) {
      record.timer = setTimeout(() => {
        record.timer = null;
        flushNow(sessionId, record);
      }, FLUSH_DELAY_MS);
    }
  };

  const pause: TerminalSessionLogService['pause'] = (sessionId) => {
    const record = records.get(sessionId);
    if (!record || record.status !== 'logging') return;
    flushNow(sessionId, record);
    record.stripper.flush();
    record.status = 'paused';
    notify(sessionId, record);
  };

  const resume: TerminalSessionLogService['resume'] = (sessionId) => {
    const record = records.get(sessionId);
    if (!record || record.status !== 'paused') return;
    record.status = 'logging';
    notify(sessionId, record);
  };

  const stop: TerminalSessionLogService['stop'] = async (sessionId) => {
    const record = records.get(sessionId);
    if (!record) return;
    if (record.status !== 'idle') flushNow(sessionId, record);
    if (record.timer !== null) {
      clearTimeout(record.timer);
      record.timer = null;
    }
    record.stripper.flush();
    record.buffer = '';
    // 先切 idle 再等链：停止过程中到达的输出不能再排进来。
    record.status = 'idle';
    notify(sessionId, record);
    await record.chain;
  };

  const dispose: TerminalSessionLogService['dispose'] = async (sessionId) => {
    await stop(sessionId);
    records.delete(sessionId);
  };

  const flushAll: TerminalSessionLogService['flushAll'] = async () => {
    const pending: Promise<void>[] = [];
    for (const [sessionId, record] of records) {
      flushNow(sessionId, record);
      pending.push(record.chain);
    }
    await Promise.all(pending);
  };

  const getState: TerminalSessionLogService['getState'] = (sessionId) => {
    const record = records.get(sessionId);
    return record ? snapshot(record) : { ...EMPTY_STATE };
  };

  const subscribe: TerminalSessionLogService['subscribe'] = (listener) => {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  };

  return {
    start,
    stop,
    pause,
    resume,
    append,
    dispose,
    flushAll,
    getState,
    subscribe,
  };
}

export const terminalSessionLog = createTerminalSessionLog();
