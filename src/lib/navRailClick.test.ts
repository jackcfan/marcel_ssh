import { describe, expect, it } from 'vitest';
import { resolveNavRailClick } from './navRailClick';
import type { ViewProvider } from './types';

const provider = (patch: Partial<ViewProvider>): ViewProvider => ({
  id: 'x',
  pluginId: 'builtin',
  mount: 'sidebar',
  title: 'x',
  icon: { kind: 'react', node: null },
  order: 10,
  component: async () => ({ default: () => null }),
  ...patch,
});

describe('resolveNavRailClick', () => {
  it('collapses the sidebar when clicking the active sidebar item while open', () => {
    expect(
      resolveNavRailClick({
        id: 'a',
        activeId: 'a',
        sidebarOpen: true,
        provider: provider({ id: 'a' }),
      }),
    ).toEqual({ kind: 'toggle-sidebar' });
  });

  it('expands the sidebar when clicking the active sidebar item while closed', () => {
    expect(
      resolveNavRailClick({
        id: 'a',
        activeId: 'a',
        sidebarOpen: false,
        provider: provider({ id: 'a' }),
      }),
    ).toEqual({ kind: 'toggle-sidebar' });
  });

  it('switches and keeps the sidebar open when clicking another sidebar item', () => {
    expect(
      resolveNavRailClick({
        id: 'b',
        activeId: 'a',
        sidebarOpen: true,
        provider: provider({ id: 'b' }),
      }),
    ).toEqual({ kind: 'switch', openSidebar: false });
  });

  it('switches and opens the sidebar when clicking another sidebar item while closed', () => {
    expect(
      resolveNavRailClick({
        id: 'b',
        activeId: 'a',
        sidebarOpen: false,
        provider: provider({ id: 'b' }),
      }),
    ).toEqual({ kind: 'switch', openSidebar: true });
  });

  it('does nothing when clicking the active exclusive view', () => {
    expect(
      resolveNavRailClick({
        id: 'builtin.settings',
        activeId: 'builtin.settings',
        sidebarOpen: true,
        provider: provider({ id: 'builtin.settings', mount: 'center', exclusive: true }),
      }),
    ).toEqual({ kind: 'none' });
  });

  it('does not toggle the sidebar for an active non-sidebar view', () => {
    expect(
      resolveNavRailClick({
        id: 'plugin.center',
        activeId: 'plugin.center',
        sidebarOpen: true,
        provider: provider({ id: 'plugin.center', pluginId: 'p', mount: 'center' }),
      }),
    ).toEqual({ kind: 'none' });
  });

  it('treats a plugin sidebar view like a builtin sidebar view', () => {
    expect(
      resolveNavRailClick({
        id: 'plugin.sidebar',
        activeId: 'plugin.sidebar',
        sidebarOpen: true,
        provider: provider({ id: 'plugin.sidebar', pluginId: 'p', mount: 'sidebar' }),
      }),
    ).toEqual({ kind: 'toggle-sidebar' });
  });

  it('does not open the sidebar for a non-sidebar view that is not active', () => {
    expect(
      resolveNavRailClick({
        id: 'plugin.center',
        activeId: 'a',
        sidebarOpen: false,
        provider: provider({ id: 'plugin.center', pluginId: 'p', mount: 'center' }),
      }),
    ).toEqual({ kind: 'switch', openSidebar: false });
  });

  it('treats an unknown provider as non-sidebar', () => {
    expect(
      resolveNavRailClick({
        id: 'missing',
        activeId: 'missing',
        sidebarOpen: true,
        provider: undefined,
      }),
    ).toEqual({ kind: 'none' });
  });
});
