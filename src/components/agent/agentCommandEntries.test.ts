import { describe, expect, it } from 'vitest';
import type { Skill } from '@/lib/types';
import { buildAgentCommandEntries } from './agentCommandEntries';

const mk = (id: string, name: string): Skill => ({
  id, name, description: '', prompt: name, enabled: true, position: 0, createdAt: '', updatedAt: '',
});

describe('buildAgentCommandEntries', () => {
  const skills = [mk('a', '排错'), mk('b', '部署')];
  const names = (exclude?: string[]) => buildAgentCommandEntries({
    modeSubmenu: false, query: '', skills, currentModeLabel: '', excludeSkillIds: exclude,
  }).flatMap((e) => (e.kind === 'skill' ? [e.skill.name] : []));

  it('lists every user skill by default', () => {
    expect(names()).toEqual(['排错', '部署']);
  });

  it('hides skills that are already tagged so another one can be picked', () => {
    expect(names(['a'])).toEqual(['部署']);
    expect(names(['a', 'b'])).toEqual([]);
  });

  describe('分叉会话命令', () => {
    const commandIds = (query: string) =>
      buildAgentCommandEntries({ modeSubmenu: false, query, skills, currentModeLabel: '' }).flatMap((e) =>
        e.kind === 'command' ? [e.id] : [],
      );

    it('命令列表里有，并且中英文关键字都能搜到', () => {
      expect(commandIds('')).toContain('fork');
      expect(commandIds('fork')).toEqual(['fork']);
      expect(commandIds('分叉')).toEqual(['fork']);
      expect(commandIds('分支')).toEqual(['fork']);
    });

    it('不会被别的命令的关键字误匹配', () => {
      expect(commandIds('压缩')).toEqual(['compact']);
      expect(commandIds('agent')).toEqual(['toggle-mode']);
    });
  });

  describe('英文命令与前缀匹配', () => {
    const commandIds = (query: string) =>
      buildAgentCommandEntries({ modeSubmenu: false, query, skills, currentModeLabel: '' }).flatMap((e) =>
        e.kind === 'command' ? [e.id] : [],
      );

    it('每条命令只有一个英文命令，按前缀匹配', () => {
      expect(commandIds('agent')).toEqual(['toggle-mode']);
      expect(commandIds('compact')).toEqual(['compact']);
      expect(commandIds('fork')).toEqual(['fork']);
      expect(commandIds('clear')).toEqual(['clear']);
    });

    it('/con 不再误命中（旧版靠共享的 context 关键词同时命中两条命令）', () => {
      expect(commandIds('con')).toEqual([]);
    });

    it('前缀匹配：非前缀子串不再命中', () => {
      expect(commandIds('ompact')).toEqual([]);
      expect(commandIds('lear')).toEqual([]);
      expect(commandIds('ontext')).toEqual([]);
    });

    it('共同前缀 c 命中 compact 与 clear', () => {
      expect(commandIds('c')).toEqual(['compact', 'clear']);
    });
  });
});
