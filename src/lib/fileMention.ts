import type { SftpFileEntry } from '@/lib/types';

export interface MentionToken {
  /** `@` 在文本中的下标。 */
  start: number;
  /** token 结束位置（不含），即 `@` 后第一个空白处或文本末尾。 */
  end: number;
  /** 光标之前已输入的部分（不含 `@`）。 */
  typed: string;
}

export interface MentionTarget {
  /** 用于列目录的绝对目录。 */
  dir: string;
  /** 目录下用于过滤的名称前缀。 */
  prefix: string;
}

export interface MentionInsertion {
  text: string;
  caret: number;
  /** 目录补全后继续列出该目录，面板保持打开。 */
  keepOpen: boolean;
}

const MENTION_BEFORE_RE = /(^|\s)@([^\s]*)$/;

/**
 * 取光标前文本，若以「行首/空白 + @ + 非空白串」结尾则返回该 token。
 *
 * 行首或空白后的判断避免邮箱、代码里的 `@` 误触发；`typed` 只取光标前的部分，
 * 而 `end` 覆盖光标后仍然是非空白的整段，保证补全会替换整个 token。
 */
export function extractMentionToken(text: string, caret: number): MentionToken | null {
  const before = text.slice(0, caret);
  const match = MENTION_BEFORE_RE.exec(before);
  if (!match) return null;
  const typed = match[2];
  const start = before.length - typed.length - 1;
  let end = start + 1;
  while (end < text.length && !/\s/.test(text[end])) end += 1;
  return { start, end, typed };
}

/** POSIX 绝对路径归一化：丢弃空段与 `.`，`..` 弹栈且不越过根。 */
function normalizeAbsolute(path: string): string {
  const parts: string[] = [];
  for (const part of path.split('/')) {
    if (part === '' || part === '.') continue;
    if (part === '..') {
      parts.pop();
      continue;
    }
    parts.push(part);
  }
  return '/' + parts.join('/');
}

/**
 * 把用户输入的 `@` 后路径解析为「目录 + 前缀」。
 *
 * - `/etc/ng` → `/etc` + `ng`
 * - `~/conf` → home + `conf`
 * - `nginx/co` → `<baseDir>/nginx` + `co`
 * - `../et` → normalize(`<baseDir>/..`) + `et`
 * - 空 → baseDir + 空前缀
 */
export function resolveMentionTarget(
  typed: string,
  baseDir: string,
  homeDir: string | null,
): MentionTarget | null {
  const isHome = typed === '~' || typed.startsWith('~/');
  const slash = typed.lastIndexOf('/');
  const dirInput = isHome && typed === '~' ? '~' : slash >= 0 ? typed.slice(0, slash) : '';
  const prefix = isHome && typed === '~' ? '' : slash >= 0 ? typed.slice(slash + 1) : typed;

  let joined: string;
  if (isHome) {
    if (!homeDir) return null;
    joined = homeDir + '/' + dirInput.slice(1);
  } else if (typed.startsWith('/')) {
    joined = dirInput || '/';
  } else {
    joined = baseDir + '/' + dirInput;
  }
  return { dir: normalizeAbsolute(joined), prefix };
}

/**
 * 候选过滤与排序：隐藏项（`.` 开头）仅当前缀也以 `.` 开头时出现；前缀大小写敏感；
 * 目录优先，其次按名字码点排序。
 */
export function filterMentionEntries(entries: SftpFileEntry[], prefix: string): SftpFileEntry[] {
  const showHidden = prefix.startsWith('.');
  return entries
    .filter((entry) => (showHidden || !entry.name.startsWith('.')) && entry.name.startsWith(prefix))
    .sort((a, b) => {
      if (a.is_dir !== b.is_dir) return a.is_dir ? -1 : 1;
      if (a.name < b.name) return -1;
      if (a.name > b.name) return 1;
      return 0;
    });
}

/** 用绝对路径替换整个 token：目录补 `/` 并保持面板打开，文件补尾随空格并关闭。 */
export function buildMentionInsertion(
  source: string,
  token: MentionToken,
  dir: string,
  entry: Pick<SftpFileEntry, 'name' | 'is_dir'>,
): MentionInsertion {
  const absolute = dir === '/' ? '/' + entry.name : dir + '/' + entry.name;
  const inserted = `@${absolute}${entry.is_dir ? '/' : ' '}`;
  return {
    text: source.slice(0, token.start) + inserted + source.slice(token.end),
    caret: token.start + inserted.length,
    keepOpen: entry.is_dir,
  };
}
