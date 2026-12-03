# 终端 Alt+Insert 粘贴选中文本设计

日期：2026-12-02
状态：已批准并实现
范围：Windows 桌面端终端（xterm）

## 目标与动机

桌面临端里已支持 `Shift+Insert` 粘贴剪贴板，但用户经常只是想复用终端里**刚选中的那段文字**（路径、命令片段、错误信息），走剪贴板要额外按一次复制。本期让用户在终端中选中文本后按 `Alt+Insert`，直接把选区送到远端 shell 的光标处。

## 目标行为

- 终端有选区时按 `Alt+Insert`：把 `xterm.getSelection()` 的文本作为输入发送给当前 SSH 会话，等价于在远端命令行光标处键入。
- 选中文本含换行（`\n` / `\r`）时，不直接发送，复用现有 `PasteConfirmDialog` 告警与二次确认；确认后整段发送，取消则什么都不做。
- 终端**没有选区**时按 `Alt+Insert`：什么都不做（按用户决定），且不把该按键透传给 xterm / 远端。
- 普通 `Shift+Insert`（剪贴板粘贴）、右键菜单「粘贴」、`Ctrl+V` 的现有行为保持不变。

## 非目标

- 不改变移动端终端（快捷键不适用）。
- 不新增右键菜单项，也不改菜单里的快捷键提示。
- 不做跨终端 / 系统主选区（X11 primary selection）集成，只使用 xterm 自身选区。
- 不改后端 SSH 输入协议。

## 约束

- 按键入口是 `TerminalInstanceManager.mountTerminal()` 里的 `attachCustomKeyEventHandler`；调试虚拟会话（`isDebugSession`）不挂该处理器，保持原样。
- 多行告警必须与剪贴板粘贴共用 `PasteConfirmDialog` 与 `setPasteConfirm`，避免两套判定。
- 终端可能处于休眠/唤醒状态，但按键事件只来自已挂载的 xterm 实例，无需额外处理。

## 方案选择（已确认）

1. **抽出 `pasteText(sessionId, text)`，剪贴板与选区共用**（选它）。
   - 单行直发、多行弹确认的判定只写一处；今后改告警策略不会漏掉选区路径。
2. 在 `Alt+Insert` 分支里直接 `sshSendInput`，不复用确认流程——否决：多行选区分分钟执行意外命令，与现有安全约束冲突。
3. 先把选区写进系统剪贴板再调 `pasteFromClipboard`——否决：会覆盖用户剪贴板，且多一次 IPC，语义也不对。

## 详细设计

`src/components/terminal/TerminalInstanceManager.ts`：

```ts
/** 粘贴一段文本：单行直发，多行走确认。剪贴板与选区共用。 */
async pasteText(sessionId: string, text: string): Promise<void> {
  if (!text) return;
  if (text.includes('\n') || text.includes('\r')) {
    this.setPasteConfirm({ text, sessionId });
  } else {
    await sshSendInput(sessionId, text);
  }
}

async pasteFromClipboard(sessionId: string): Promise<void> {
  try {
    const text = await readText();
    await this.pasteText(sessionId, text);
  } catch (err) {
    console.error('Failed to paste from clipboard:', err);
  }
}
```

`attachCustomKeyEventHandler` 新增分支（与现有 `Shift+Insert` 分支并列）：

```ts
if (
  event.type === 'keydown' &&
  event.altKey &&
  !event.shiftKey &&
  !event.ctrlKey &&
  !event.metaKey &&
  event.key === 'Insert'
) {
  event.preventDefault();
  if (terminal.hasSelection()) {
    void this.pasteText(sessionId, terminal.getSelection());
  }
  return false; // 无选区也吞掉，避免透传给远端
}
```

多行确认后的发送仍由 `Terminal.tsx` 现有 `PasteConfirmDialog onConfirm` 完成，无需改动。

## 测试

`src/components/terminal/TerminalInstanceManager.test.ts`（jsdom，FakeTerminal 需补 `getSelection()`）：

- `Alt+Insert` 有单行选区：`preventDefault` 被调用、返回 `false`、`sshSendInput` 收到选区文本。
- `Alt+Insert` 有多行选区：不直接发送，`onPasteConfirmChange` 收到 `{ text, sessionId }`。
- `Alt+Insert` 无选区：不读剪贴板、不发送，但仍 `preventDefault` 并返回 `false`。
- 现有 `Shift+Insert`、`Ctrl+V` 行为测试保持通过。

## 验证

- `pnpm vitest run src/components/terminal/TerminalInstanceManager.test.ts`
- `pnpm exec tsc --noEmit`
- `pnpm exec eslint src --quiet`
