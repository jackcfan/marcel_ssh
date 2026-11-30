// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import type { AppSettings, EnvironmentVariable } from '@/lib/types';
import { SettingsActionsProvider } from './SettingsActionsContext';
import { EnvironmentVariablesSection } from './EnvironmentVariablesSection';

const { saveEnvVarValue, deleteEnvVarValue, hasEnvVarValue } = vi.hoisted(() => ({
  saveEnvVarValue: vi.fn(),
  deleteEnvVarValue: vi.fn(),
  hasEnvVarValue: vi.fn(),
}));

vi.mock('@/lib/tauri', () => ({
  saveEnvVarValue,
  deleteEnvVarValue,
  hasEnvVarValue,
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;
let host: HTMLDivElement | null = null;

function providerValue(environmentVariables: EnvironmentVariable[]) {
  return {
    settings: { environmentVariables } as AppSettings,
    update: vi.fn(),
    setPreview: vi.fn(),
    saving: false,
    saveError: null,
    validationErrors: [] as string[],
    registerValidator: vi.fn(),
    clearValidationErrors: vi.fn(),
  };
}

async function render(vars: EnvironmentVariable[]) {
  host = document.createElement('div');
  document.body.appendChild(host);
  const r = createRoot(host);
  root = r;
  await act(async () => {
    r.render(
      <SettingsActionsProvider value={providerValue(vars)}>
        <EnvironmentVariablesSection />
      </SettingsActionsProvider>,
    );
  });
}

function clickButton(text: string) {
  const btn = Array.from(document.querySelectorAll('button')).find((b) =>
    b.textContent?.includes(text),
  );
  if (!btn) throw new Error(`找不到按钮：${text}`);
  act(() => btn.click());
}

beforeEach(() => {
  vi.clearAllMocks();
  saveEnvVarValue.mockResolvedValue(undefined);
  deleteEnvVarValue.mockResolvedValue(undefined);
  hasEnvVarValue.mockResolvedValue(false);
});

afterEach(() => {
  act(() => root?.unmount());
  host?.remove();
  document.body.innerHTML = '';
});

describe('EnvironmentVariablesSection', () => {
  it('空态提示还没有环境变量', async () => {
    await render([]);
    expect(document.body.textContent).toContain('还没有环境变量');
  });

  it('表格展示非加密变量的键 / 值 / 备注与「否」', async () => {
    await render([{ key: 'db_host', encrypted: false, value: '1.2.3.4', remark: '库地址' }]);
    const text = document.body.textContent ?? '';
    expect(text).toContain('db_host');
    expect(text).toContain('1.2.3.4');
    expect(text).toContain('库地址');
    expect(text).toContain('否');
  });

  it('加密变量在本机有值时展示「********」与「是」', async () => {
    hasEnvVarValue.mockResolvedValue(true);
    await render([{ key: 'db_password', encrypted: true, remark: '库密码' }]);
    const text = document.body.textContent ?? '';
    expect(text).toContain('********');
    expect(text).toContain('是');
  });

  it('加密变量在本机没有值时留空，不展示星号', async () => {
    hasEnvVarValue.mockResolvedValue(false);
    await render([{ key: 'db_password', encrypted: true, remark: '库密码' }]);
    const text = document.body.textContent ?? '';
    expect(text).not.toContain('********');
    expect(text).toContain('是');
  });

  it('点「新建环境变量」弹出编辑框', async () => {
    await render([]);
    clickButton('新建环境变量');
    const text = document.body.textContent ?? '';
    expect(text).toContain('键');
    expect(text).toContain('加密（值不同步，本机专用）');
  });

  it('修改加密变量时编辑器显示「值（只写不回显）」', async () => {
    await render([{ key: 'db_password', encrypted: true, remark: '库密码' }]);
    clickButton('修改');
    const text = document.body.textContent ?? '';
    expect(text).toContain('值（只写不回显）');
  });
});
