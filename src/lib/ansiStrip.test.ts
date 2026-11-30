import { describe, expect, it } from 'vitest';
import { AnsiStripper } from './ansiStrip';

describe('AnsiStripper', () => {
  it('去掉 SGR 颜色并保留正文', () => {
    const s = new AnsiStripper();
    expect(s.push('\x1b[31mred\x1b[0m')).toBe('red');
  });

  it('保留 \\t \\n \\r，去掉其他 C0 控制字符', () => {
    const s = new AnsiStripper();
    expect(s.push('a\x00b\x08c\td\ne\rf')).toBe('abc\td\ne\rf');
  });

  it('去掉 OSC（BEL 与 ST 两种结尾）及 DCS', () => {
    const s = new AnsiStripper();
    expect(s.push('\x1b]0;title\x07hello')).toBe('hello');
    expect(s.push('\x1b]8;;http://x\x1b\\link\x1b]8;;\x1b\\')).toBe('link');
    expect(s.push('\x1bP1;2|data\x1b\\after')).toBe('after');
  });

  it('跨 chunk 的 CSI 不泄漏残片', () => {
    const s = new AnsiStripper();
    expect(s.push('\x1b[3')).toBe('');
    expect(s.push('1mred')).toBe('red');
  });

  it('跨 chunk 的 OSC 不泄漏残片', () => {
    const s = new AnsiStripper();
    expect(s.push('\x1b]0;ti')).toBe('');
    expect(s.push('tle\x07ok')).toBe('ok');
  });

  it('识别 8-bit CSI 引入符', () => {
    const s = new AnsiStripper();
    expect(s.push('\x9b31mred')).toBe('red');
  });

  it('不破坏 CJK 文本', () => {
    const s = new AnsiStripper();
    expect(s.push('中文\x1b[32m绿色\x1b[0m')).toBe('中文绿色');
  });

  it('flush 丢弃未完成的转义前缀', () => {
    const s = new AnsiStripper();
    expect(s.push('\x1b[3')).toBe('');
    s.flush();
    expect(s.push('done')).toBe('done');
  });

  it('去掉两字节 ESC 序列（如保存光标 ESC 7）', () => {
    const s = new AnsiStripper();
    expect(s.push('\x1b7save')).toBe('save');
  });
});
