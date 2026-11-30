import type { RemotePathEntry } from '@/lib/types';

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

/**
 * 取光标前文本，若以 `@` + 非空白串结尾则返回该 token。
 *
 * `@` 只有在行首、空白后或标点后才算补全起点：`abc@/boot/`、`看看@/data`
 * 里的 `@` 紧贴文字，不触发；`，@/data`、`(@/data`、` @/data` 可以。
 * 这样邮箱、代码里的 `@` 不会误触发，也不会在普通单词中间冒出候选面板。
 *
 * `typed` 只取光标前的部分，而 `end` 覆盖光标后仍然是非空白的整段，保证补全
 * 会替换整个 token。
 */
export function extractMentionToken(text: string, caret: number): MentionToken | null {
  const before = text.slice(0, caret);
  const start = before.lastIndexOf('@');
  if (start < 0) return null;
  const typed = before.slice(start + 1);
  if (/\s/.test(typed)) return null;
  const previous = start > 0 ? before[start - 1] : '';
  if (previous && !/[\s\p{P}]/u.test(previous)) return null;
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
 * 只接受从根目录开始的绝对路径（agent 没有工作目录概念，相对路径会误导）：
 * - `/data` → `/` + `data`
 * - `/etc/ng` → `/etc` + `ng`
 * - `/etc/` → `/etc` + 空前缀
 * - 空、`~`、`var/log`、`../x` → null（不弹补全）
 */
export function resolveMentionTarget(typed: string): MentionTarget | null {
  if (!typed.startsWith('/')) return null;
  const slash = typed.lastIndexOf('/');
  const dirInput = slash === 0 ? '/' : typed.slice(0, slash);
  const prefix = typed.slice(slash + 1);
  return { dir: normalizeAbsolute(dirInput), prefix };
}

/**
 * 候选过滤与排序：隐藏项（`.` 开头）仅当前缀也以 `.` 开头时出现；前缀大小写敏感；
 * 目录优先，其次按名字码点排序。
 */
export function filterMentionEntries(entries: RemotePathEntry[], prefix: string): RemotePathEntry[] {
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
  entry: Pick<RemotePathEntry, 'name' | 'is_dir'>,
): MentionInsertion {
  const absolute = dir === '/' ? '/' + entry.name : dir + '/' + entry.name;
  const inserted = `@${absolute}${entry.is_dir ? '/' : ' '}`;
  return {
    text: source.slice(0, token.start) + inserted + source.slice(token.end),
    caret: token.start + inserted.length,
    keepOpen: entry.is_dir,
  };
}
