import { describe, expect, it } from 'vitest';
import type { SftpFileEntry } from '@/lib/types';
import {
  buildMentionInsertion,
  extractMentionToken,
  filterMentionEntries,
  resolveMentionTarget,
} from './fileMention';

const entry = (name: string, is_dir = false): SftpFileEntry => ({
  name,
  is_dir,
  is_file: !is_dir,
  is_symlink: false,
  size: 0,
  mode: 0o644,
});

describe('extractMentionToken', () => {
  it('finds a token after whitespace and uses the typed part before the caret', () => {
    expect(extractMentionToken('hello @var/lo', 13)).toEqual({
      start: 6,
      end: 13,
      typed: 'var/lo',
    });
  });

  it('ignores email-like @ and @ not at a word boundary', () => {
    expect(extractMentionToken('a@b', 3)).toBeNull();
    expect(extractMentionToken('x@y z', 3)).toBeNull();
  });

  it('accepts a bare @ and a token at the start of the line', () => {
    expect(extractMentionToken('@', 1)).toEqual({ start: 0, end: 1, typed: '' });
    expect(extractMentionToken('@etc', 4)).toEqual({ start: 0, end: 4, typed: 'etc' });
  });

  it('replaces the whole token when the caret sits inside it', () => {
    expect(extractMentionToken('@a/b c', 3)).toEqual({ start: 0, end: 4, typed: 'a/' });
  });

  it('requires @ to follow the start, whitespace, or punctuation', () => {
    expect(extractMentionToken('@/boot/', 7)).toEqual({ start: 0, end: 7, typed: '/boot/' });
    expect(extractMentionToken('hello @/boot/', 13)).toEqual({
      start: 6,
      end: 13,
      typed: '/boot/',
    });
    expect(extractMentionToken('看看，@/data', 9)).toEqual({
      start: 3,
      end: 9,
      typed: '/data',
    });
    expect(extractMentionToken('(@/data', 7)).toEqual({ start: 1, end: 7, typed: '/data' });

    expect(extractMentionToken('abc@/boot/', 10)).toBeNull();
    expect(extractMentionToken('看看@/data', 8)).toBeNull();
    expect(extractMentionToken('看看@data', 7)).toBeNull();
  });
});

describe('resolveMentionTarget', () => {
  it('resolves absolute paths from the root only', () => {
    expect(resolveMentionTarget('/data')).toEqual({ dir: '/', prefix: 'data' });
    expect(resolveMentionTarget('/etc/ng')).toEqual({ dir: '/etc', prefix: 'ng' });
    expect(resolveMentionTarget('/etc/')).toEqual({ dir: '/etc', prefix: '' });
    expect(resolveMentionTarget('/')).toEqual({ dir: '/', prefix: '' });
  });

  it('rejects everything that does not start with a slash', () => {
    expect(resolveMentionTarget('')).toBeNull();
    expect(resolveMentionTarget('data')).toBeNull();
    expect(resolveMentionTarget('var/log')).toBeNull();
    expect(resolveMentionTarget('~')).toBeNull();
    expect(resolveMentionTarget('~/conf')).toBeNull();
    expect(resolveMentionTarget('../et')).toBeNull();
  });

  it('normalizes . and .. without escaping the root', () => {
    expect(resolveMentionTarget('/../../x')).toEqual({ dir: '/', prefix: 'x' });
    expect(resolveMentionTarget('/a/./b/../c')).toEqual({ dir: '/a', prefix: 'c' });
    expect(resolveMentionTarget('//etc//ng')).toEqual({ dir: '/etc', prefix: 'ng' });
  });
});

describe('filterMentionEntries', () => {
  it('puts directories first, sorts by name, and filters by case-sensitive prefix', () => {
    const entries = [entry('b.txt'), entry('a.txt'), entry('zdir', true), entry('adir', true), entry('Abc')];
    expect(filterMentionEntries(entries, 'a').map((e) => e.name)).toEqual(['adir', 'a.txt']);
    expect(filterMentionEntries(entries, '').map((e) => e.name)).toEqual([
      'adir', 'zdir', 'Abc', 'a.txt', 'b.txt',
    ]);
  });

  it('hides dotfiles unless the prefix starts with a dot', () => {
    const entries = [entry('.env'), entry('.git', true), entry('app.log')];
    expect(filterMentionEntries(entries, '').map((e) => e.name)).toEqual(['app.log']);
    expect(filterMentionEntries(entries, '.').map((e) => e.name)).toEqual(['.git', '.env']);
  });
});

describe('buildMentionInsertion', () => {
  const token = { start: 4, end: 8, typed: 'old' };

  it('completes directories with a trailing slash and keeps the panel open', () => {
    expect(buildMentionInsertion('abc @old rest', token, '/etc', {
      name: 'nginx', is_dir: true,
    })).toEqual({
      text: 'abc @/etc/nginx/ rest',
      caret: 16,
      keepOpen: true,
    });
  });

  it('completes files with an absolute path and a trailing space', () => {
    expect(buildMentionInsertion('@old', { start: 0, end: 4, typed: 'old' }, '/etc', {
      name: 'nginx.conf', is_dir: false,
    })).toEqual({
      text: '@/etc/nginx.conf ',
      caret: 17,
      keepOpen: false,
    });
  });

  it('joins the root directory without a double slash and keeps spaces verbatim', () => {
    expect(buildMentionInsertion('@x', { start: 0, end: 2, typed: 'x' }, '/', {
      name: 'my file.txt', is_dir: false,
    }).text).toBe('@/my file.txt ');
  });
});
