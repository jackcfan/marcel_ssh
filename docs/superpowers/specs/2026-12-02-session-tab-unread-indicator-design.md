# 会话标签栏：关闭按钮收窄 + 后台新输出提示

日期：2026-12-02
状态：已批准，已实现

## 意图

桌面端会话标签（`src/components/terminal/TabBar.tsx`）有两个问题：

1. 右侧关闭按钮固定在 flex 流里，占 20px 宽 + 8px 间距，而左侧状态点只有 6px，
   标签宽高不平衡、也更占横向空间。
2. 后台会话有新输出（例如 `tail -f`）时没有任何提示，用户只能逐个标签翻看。

目标：关闭按钮不再占布局宽度；非当前会话在后台收到远端输出时，左侧绿点变黄；
切到该会话后立即恢复绿色。当前正在查看的会话永远保持绿色。

## 非目标

- 不改移动端。移动端一次只显示一个会话，没有多会话标签栏，也没有该绿点。
- 不改 Agent 状态指示器（`AgentStatusIndicator`）的语义。
- 不新增声音、角标数字或系统通知。

## 方案

### 1. 关闭按钮改为悬浮覆盖

`TabBar` 的标签容器加 `relative`，关闭按钮改为 `absolute right-0 top-1/2
-translate-y-1/2`，从 flex 流中移除。标签因此收窄约 28px（20px 按钮 + 8px gap），
右侧只剩 `px-3` 留白。

- 按钮尺寸 `h-4 w-4`（16px），`X` 图标 12px：既不占布局，也只在悬停时压住内容
  边缘约 4px；悬停时本来就在看这个标签，可接受。
- 保留 `opacity-0 group-hover:opacity-100 focus-visible:opacity-100`，行为不变。
- 重命名输入框激活时不渲染关闭按钮，避免浮在输入框上。
- 断开会话的「重连」按钮仍在流内；关闭按钮只在悬停时覆盖其右缘约 1–4px，
  不遮挡图标本身。

### 2. 标签标题不再加 `:序号`

当前 `TabBar` 会对同名连接按创建时间追加 `:0` / `:1` 消歧。去掉这套逻辑：
标签只显示自定义标题，否则显示连接名；重名保持同名。文件名 / 工具里的连接名
消歧后缀（`lib/fileLink.ts`）是另一套后端约定，不受影响。

### 3. 后台新输出提示（黄点）

数据：新增 `src/stores/sessionActivityStore.ts`，只存 `unreadSessionIds:
Record<string, true>`，提供 `markUnread(id)` / `clearUnread(id)`。
独立 store 避免 `TerminalInstanceManager` 反向 import `sessionStore` 形成循环。

判定：`TerminalInstanceManager.deliver()` 是所有远端输出（`ssh://output/*`）的
唯一入口。新增一个可注册回调 `setOutputActivityCallback`；当
`!instance.visible` 时通知回调。`Terminal.tsx` 注册回调，并再判一次
`useSessionStore.getState().activeSessionId !== sessionId` 后才 `markUnread`，
覆盖切标签瞬间 `visible` 尚未更新的竞态。

清除：`sessionStore.setActiveSession(id)` 同步调用 `clearUnread(id)`；会话断开 /
移除时也清掉，避免残留。

呈现：`StatusDot` 新增 `unread?: boolean`，输出 `data-unread`；CSS 只在
`data-status='connected'` 且 `data-unread='true'` 时把点（及光晕）改为
`--color-amber-400`。断开灰、错误红优先于未读黄，不改变原有状态语义。
`TabBar` 渲染时传 `unread={!isActive && !!unreadSessionIds[session.id]}`，
双保险保证当前会话永不变黄。

## 测试

- `sessionActivityStore`：标记 / 清除幂等。
- `sessionStore.setActiveSession`：切到未读会话后清除未读。
- `TerminalInstanceManager`：后台（`visible=false`）输出触发回调，前台输出不触发。
- `TabBar`：未读非活动标签的点带 `data-unread="true"`；活动标签即使被标记也不带。
- `TabBar`：同名会话直接显示相同标题，不再出现 `:0` / `:1` 后缀。

## 风险与取舍

- 「任何后台输出」都会触发黄点，包括 shell 提示符重绘等轻微输出；这正是
  `tail -f` 场景想要的灵敏度。若后续觉得太吵，可再加「静默 N 毫秒后忽略」策略。
- 关闭按钮悬浮覆盖在极窄标签上会压住标签尾部几个像素；只发生在悬停时，
  与浏览器标签栏的常见做法一致。
