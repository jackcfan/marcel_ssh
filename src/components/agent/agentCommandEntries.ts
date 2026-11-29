import { AGENT_MODES } from '@/lib/constants';
import { isBuiltinSkill, sortSkillsForDisplay } from '@/lib/builtinSkills';
import type { AgentMode, Skill } from '@/lib/types';

/**
 * `/` 命令面板的条目模型与过滤逻辑（纯函数，与组件解耦以便单测）。
 */

export type MenuEntry =
  | { kind: 'header'; title: string }
  | { kind: 'command'; id: 'toggle-mode' | 'compact' | 'fork' | 'clear'; label: string; command: string; hint?: string }
  | { kind: 'skill'; skill: Skill }
  | { kind: 'mode'; mode: (typeof AGENT_MODES)[number] };

const FORK_KEYWORDS = ['分叉', '分支', '另开', '复制会话'];

export function isCommandDraft(input: string): boolean {
  return input.startsWith('/') && !/\s/.test(input);
}

/**
 * `/` 命令匹配：前缀匹配（而非子串），避免 `/con` 同时命中 compact 与 clear。
 * - label：中文名按前缀匹配（「压缩」命中「压缩上下文」）
 * - command：唯一英文命令按前缀匹配（`/comp` 命中 compact）
 * - keywords：中文别名按前缀匹配
 */
function matchesCommand(label: string, command: string, keywords: string[], query: string): boolean {
  if (!query) return true;
  const q = query.toLowerCase();
  return (
    label.toLowerCase().startsWith(q) ||
    command.startsWith(q) ||
    keywords.some((k) => k.toLowerCase().startsWith(q))
  );
}

/**
 * 构建命令面板条目（分组 + 过滤）。
 * - query 为空：命令 + 全部 skill 两组
 * - query 非空：命令按 label/英文命令/中文别名做**前缀**匹配，skill 按 name/description 匹配
 * - modeSubmenu：进入三模式子菜单（无分组标题）
 */
export function buildAgentCommandEntries(opts: {
  modeSubmenu: boolean;
  query: string;
  skills: Skill[];
  currentModeLabel: string;
  /** 已加成标签的 skill，不再重复列出 */
  excludeSkillIds?: readonly string[];
}): MenuEntry[] {
  const { modeSubmenu, query, skills, currentModeLabel, excludeSkillIds } = opts;
  if (modeSubmenu) {
    return AGENT_MODES.map((m) => ({ kind: 'mode' as const, mode: m }));
  }
  const q = query.trim().toLowerCase();
  const commandEntries: MenuEntry[] = [];
  if (matchesCommand('切换 Agent 模式', 'agent', ['模式'], q)) {
    commandEntries.push({
      kind: 'command',
      id: 'toggle-mode',
      label: '切换 Agent 模式',
      command: 'agent',
      hint: `当前：${currentModeLabel}`,
    });
  }
  if (matchesCommand('压缩上下文', 'compact', ['压缩', '上下文'], q)) {
    commandEntries.push({
      kind: 'command',
      id: 'compact',
      label: '压缩上下文',
      command: 'compact',
    });
  }
  if (matchesCommand('分叉会话', 'fork', FORK_KEYWORDS, q)) {
    commandEntries.push({
      kind: 'command',
      id: 'fork',
      label: '分叉会话',
      command: 'fork',
      hint: '复制到新会话继续，原会话不变',
    });
  }
  if (matchesCommand('清空上下文', 'clear', ['清空', '上下文', '重置'], q)) {
    commandEntries.push({
      kind: 'command',
      id: 'clear',
      label: '清空上下文',
      command: 'clear',
    });
  }
  // 内置 skill 供 AI 调用，不进 `/` 插入面板；用户 skill 按手动排序展示
  const skillEntries: MenuEntry[] = sortSkillsForDisplay(skills)
    .filter((s) => !isBuiltinSkill(s))
    .filter((s) => !excludeSkillIds?.includes(s.id))
    .filter(
      (s) =>
        !q ||
        s.name.toLowerCase().includes(q) ||
        s.description.toLowerCase().includes(q),
    )
    .map((skill) => ({ kind: 'skill' as const, skill }));

  const result: MenuEntry[] = [];
  if (commandEntries.length > 0) {
    result.push({ kind: 'header', title: '命令' }, ...commandEntries);
  }
  if (skillEntries.length > 0) {
    result.push({ kind: 'header', title: 'SKILL' }, ...skillEntries);
  }
  return result;
}

/** 当前模式的中文标签（面板「切换 Agent 模式」的提示用）。 */
export function agentModeLabel(mode: AgentMode): string {
  return AGENT_MODES.find((m) => m.value === mode)?.label ?? '';
}
