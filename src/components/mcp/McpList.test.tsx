// @vitest-environment jsdom
import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import type { McpServer, McpServerRuntimeStatus } from '@/lib/types';

(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true;

/** 模拟 McpList 拉回来的服务器与运行时状态。两个服务器各自发现不同名的工具。 */
const mocks = vi.hoisted(() => ({
  servers: [] as McpServer[],
  statuses: [] as McpServerRuntimeStatus[],
}));

vi.mock('@/stores/mcpStore', () => ({
  useMcpStore: (selector: (s: Record<string, unknown>) => unknown) =>
    selector({
      servers: mocks.servers,
      statuses: Object.fromEntries(mocks.statuses.map((st) => [st.serverId, st])),
      loading: false,
      refreshingIds: {},
      error: null,
      fetchServers: vi.fn(),
      addServer: vi.fn(),
      updateServer: vi.fn(),
      deleteServer: vi.fn(),
      toggleServer: vi.fn(),
      refreshTools: vi.fn(),
    }),
}));

vi.mock('@/stores/settingsStore', () => {
  const state = { settings: { agentModeSettings: { confirmEachCommand: false } } };
  return {
    useSettingsStore: (selector?: (s: unknown) => unknown) =>
      selector ? selector(state) : state,
  };
});

import McpList from './McpList';

function server(id: string, name: string, url: string): McpServer {
  return {
    id,
    name,
    url,
    headers: {},
    enabled: true,
    trusted: true,
    createdAt: '2026-01-01T00:00:00Z',
    updatedAt: '2026-01-01T00:00:00Z',
  };
}

function status(id: string, tools: { name: string; description: string }[]): McpServerRuntimeStatus {
  return { serverId: id, tools: tools.map((t) => ({ ...t, inputSchema: {} })), discovered: true };
}

let container: HTMLDivElement;
let root: Root;

function render() {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
  act(() => {
    root.render(<McpList />);
  });
}

function typeSearch(text: string) {
  const input = document.querySelector<HTMLInputElement>(
    'input[placeholder="搜索 MCP..."]',
  );
  if (!input) throw new Error('找不到搜索框');
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
  setter.call(input, text);
  input.dispatchEvent(new Event('input', { bubbles: true }));
}

beforeEach(() => {
  vi.clearAllMocks();
});

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  document.body.innerHTML = '';
});

describe('MCP 搜索', () => {
  it('按工具名能匹配到所属服务器（服务器名与 URL 都不含该词）', () => {
    mocks.servers = [server('a', 'Alpha', 'https://a.example.com')];
    mocks.statuses = [
      status('a', [{ name: 'list_issues', description: '列出 issue' }]),
    ];

    render();
    act(() => typeSearch('list_issues'));

    expect(document.body.textContent).toContain('Alpha');
  });

  it('按工具描述能匹配到所属服务器', () => {
    mocks.servers = [server('a', 'Alpha', 'https://a.example.com')];
    mocks.statuses = [
      status('a', [{ name: 'list_issues', description: '列出仓库 issue 清单' }]),
    ];

    render();
    act(() => typeSearch('仓库'));

    expect(document.body.textContent).toContain('Alpha');
  });

  it('按工具名搜索只留命中的服务器，不误伤未命中的', () => {
    mocks.servers = [
      server('a', 'Alpha', 'https://a.example.com'),
      server('b', 'Beta', 'https://b.example.com'),
    ];
    mocks.statuses = [
      status('a', [{ name: 'list_issues', description: '列出 issue' }]),
      status('b', [{ name: 'create_user', description: '创建用户' }]),
    ];

    render();
    act(() => typeSearch('create_user'));

    expect(document.body.textContent).toContain('Beta');
    expect(document.body.textContent).not.toContain('Alpha');
  });

  it('服务器名 / URL 关键字仍照常匹配', () => {
    mocks.servers = [server('a', 'Alpha', 'https://a.example.com')];
    mocks.statuses = [];

    render();
    act(() => typeSearch('a.example'));

    expect(document.body.textContent).toContain('Alpha');
  });
});