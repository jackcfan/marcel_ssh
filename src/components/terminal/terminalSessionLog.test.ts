// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const mocks = vi.hoisted(() => ({
  save: vi.fn<(options: unknown) => Promise<string | null>>(),
  message: vi.fn(async (..._args: unknown[]) => {}),
  exists: vi.fn(async (_path: string) => false),
  writeTextFile: vi.fn(async (_path: string, _text: string, _options?: { append?: boolean }) => {}),
}));

vi.mock('@tauri-apps/plugin-dialog', () => ({ save: mocks.save, message: mocks.message }));
vi.mock('@tauri-apps/plugin-fs', () => ({ exists: mocks.exists, writeTextFile: mocks.writeTextFile }));

import { buildLogFileName, createTerminalSessionLog } from './terminalSessionLog';

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  mocks.save.mockReset();
  mocks.exists.mockReset().mockResolvedValue(false);
  mocks.writeTextFile.mockReset().mockResolvedValue(undefined);
});
afterEach(() => vi.useRealTimers());

describe('buildLogFileName', () => {
  it('生成 标题_yyyyMMdd_HHmmss.log 并替换非法字符', () => {
    const name = buildLogFileName(' my/server:1 ', new Date(2026, 10, 30, 9, 5, 7));
    expect(name).toBe('my_server_1_20261130_090507.log');
  });
});

describe('terminalSessionLog', () => {
  it('取消保存框不改变状态', async () => {
    mocks.save.mockResolvedValue(null);
    const log = createTerminalSessionLog();
    expect(await log.start('s1', 'a.log')).toBe(false);
    expect(log.getState('s1').status).toBe('idle');
  });

  it('已存在文件先清空，新文件创建', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    mocks.exists.mockResolvedValue(true);
    const log = createTerminalSessionLog();
    await log.start('s1', 'a.log');
    expect(mocks.writeTextFile).toHaveBeenCalledWith('C:/logs/a.log', '', { append: false });

    mocks.writeTextFile.mockClear();
    mocks.save.mockResolvedValue('C:/logs/b.log');
    mocks.exists.mockResolvedValue(false);
    await log.start('s2', 'b.log');
    expect(mocks.writeTextFile).toHaveBeenCalledWith('C:/logs/b.log', '', { append: true });
  });

  it('启动写入失败时保持 idle 并提示', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    mocks.writeTextFile.mockRejectedValueOnce(new Error('denied'));
    const log = createTerminalSessionLog();
    expect(await log.start('s1', 'a.log')).toBe(false);
    expect(log.getState('s1').status).toBe('idle');
    expect(mocks.message).toHaveBeenCalledTimes(1);
  });

  it('剥码后按 200ms 缓冲追加，暂停期间丢弃，停止时 flush', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    const log = createTerminalSessionLog();
    await log.start('s1', 'a.log');
    mocks.writeTextFile.mockClear();

    log.append('s1', '\x1b[31mhello\x1b[0m');
    expect(mocks.writeTextFile).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(200);
    expect(mocks.writeTextFile).toHaveBeenCalledWith('C:/logs/a.log', 'hello', { append: true });

    mocks.writeTextFile.mockClear();
    log.pause('s1');
    log.append('s1', 'dropped');
    await vi.advanceTimersByTimeAsync(200);
    expect(mocks.writeTextFile).not.toHaveBeenCalled();

    log.resume('s1');
    log.append('s1', 'again');
    await log.stop('s1');
    expect(mocks.writeTextFile).toHaveBeenCalledWith('C:/logs/a.log', 'again', { append: true });
    expect(log.getState('s1')).toMatchObject({ status: 'idle', path: 'C:/logs/a.log' });
  });

  it('缓冲达到 32 KiB 立即写盘', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    const log = createTerminalSessionLog();
    await log.start('s1', 'a.log');
    mocks.writeTextFile.mockClear();
    log.append('s1', 'x'.repeat(32768));
    await Promise.resolve();
    expect(mocks.writeTextFile).toHaveBeenCalledTimes(1);
  });

  it('多次刷新按到达顺序追加', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    const log = createTerminalSessionLog();
    await log.start('s1', 'a.log');
    mocks.writeTextFile.mockClear();
    log.append('s1', 'a');
    await vi.advanceTimersByTimeAsync(200);
    log.append('s1', 'b');
    await log.stop('s1');
    expect(mocks.writeTextFile.mock.calls.map((c) => c[1])).toEqual(['a', 'b']);
  });

  it('写失败停止日志并弹一次消息框', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    const log = createTerminalSessionLog();
    expect(await log.start('s1', 'a.log')).toBe(true);
    mocks.writeTextFile.mockClear();
    mocks.writeTextFile.mockRejectedValueOnce(new Error('disk full'));
    log.append('s1', 'hello');
    await vi.advanceTimersByTimeAsync(200);
    await Promise.resolve();
    expect(log.getState('s1').status).toBe('idle');
    expect(mocks.message).toHaveBeenCalledTimes(1);
  });

  it('dispose 后状态被清掉', async () => {
    mocks.save.mockResolvedValue('C:/logs/a.log');
    const log = createTerminalSessionLog();
    await log.start('s1', 'a.log');
    await log.dispose('s1');
    expect(log.getState('s1')).toEqual({ status: 'idle', path: null, lastError: null });
  });
});
