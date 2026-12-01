# 导航栏按钮切换侧栏收缩/展开设计

日期：2026-12-01
状态：已批准
范围：Windows 桌面端

## 目标与动机

目前只有标题栏的 `PanelLeft` 按钮能收起/展开左侧栏（`App.tsx` 的 `handleToggleSidebar`）。
用户希望点击 NavRail 上的「会话 / Skill / MCP」等侧栏类按钮时，也能切换左侧栏的收缩与展开，
与 VS Code 活动栏的习惯一致。

## 非目标

- 不改变「设置」「调试」这两个 exclusive 整页视图的行为：点击它们只切换视图；
  已处于该页时再点同一个按钮无反应。
- 不改变标题栏 `PanelLeft` 按钮、右侧 dock 切换按钮的现有行为。
- 不改变侧栏宽度、补间动画、`effectiveSidebarOpen` 的推导规则。
- 不提交代码，不改移动端。

## 约束

- 侧栏开关的唯一真相是 `workspaceLayout.sidebarOpen`（持久化在设置里）。
- exclusive 视图（设置/调试）打开时侧栏必然隐藏，与 `sidebarOpen` 无关。
- 收起/展开必须走 `persistWorkspaceLayout({ sidebarOpen })`，复用现有 300ms 补间。

## 方案选择（已确认）

1. **只改 `App.tsx` 的 `handleNavChange`，抽出纯判断函数**（选它）。
   - 最小改动；侧栏状态仍只有 `sidebarOpen` 一个真相来源。
2. 让 `NavRail` 自己持有收起状态：否决。会与 `workspaceLayout.sidebarOpen` 形成双源，
   标题栏按钮与侧栏动画不同步。
3. 点击任何导航项都翻转侧栏：否决。切换视图时会误收起，违背常规活动栏语义。

## 详细设计

判断条件：只有 `mount === 'sidebar' && !exclusive` 的导航项才涉及侧栏。

| 点击的按钮 | 侧栏状态 | 行为 |
|---|---|---|
| 当前项（会话 / Skill / MCP） | 展开 | 收起侧栏 |
| 当前项（会话 / Skill / MCP） | 收起 | 展开侧栏 |
| 其它 sidebar 项 | 展开 | 切换视图，保持展开 |
| 其它 sidebar 项 | 收起 | 切换视图并展开 |
| 设置 / 调试（exclusive） | 任意 | 仅切换视图；再点当前项无反应 |

实现：

- 新增 `src/lib/navRailClick.ts`，导出 `resolveNavRailClick({ id, activeId, sidebarOpen, provider })`，
  返回 `toggle-sidebar` / `switch`（含 `openSidebar` 布尔）/ `none`。
- `App.tsx` 的 `handleNavChange` 按返回值执行：切换视图时保留现有的 `setActiveId` 与
  `notifyNavChange`；`toggle-sidebar` 时 `persistWorkspaceLayout({ sidebarOpen: !sidebarOpen })`。
- 点击当前项并收起侧栏时不发 `notifyNavChange`（视图没有切换）。

## 测试

`src/lib/navRailClick.test.ts` 覆盖上表五种组合，以及非 sidebar 插件的「点其它项只切换、不开侧栏」。
