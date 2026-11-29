# 审批弹窗多条命令逐条编号 实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 审批弹窗（桌面 / 手机 / MCP 页）把 `a; b` 这类多命令执行解析成逐条编号展示；单条保持原样。

**Architecture:** 一份 Rust 切分器（tree-sitter-bash 解析后按字节偏移切原始字符串）作为唯一实现；GUI 通过交互负载的 `commandSegments`、MCP 通过 `/detail` 的 `segments` 消费它。

**Tech Stack:** Rust（tree-sitter 0.25 + tree-sitter-bash，均已是依赖）、React/TS（vitest）、原生 HTML/JS（MCP 审批页）。

**Spec:** `docs/superpowers/specs/2026-11-29-approval-command-segments-design.md`

## Global Constraints

- **只按 `;` 与顶层换行切分**；`&&` / `||` / `|` 不拆（留在同一行内）。
- 引号、`$(...)`、反引号、子 shell `(...)`、`{ ... }`、控制结构、heredoc 体内的 `;` 一律不切。
- 解析失败（tree-sitter `root_node().has_error()`）→ **整段作为一条**，绝不吞内容。
- **单条命令的渲染完全不变**：三处弹窗都保留 `$ + 命令` 且不显示序号。
- 序号格式 `1.` `2.` …；命令正文 monospace、`white-space: pre-wrap`、可断长词。
- MCP 页**禁止** `innerHTML`（既有守护测试会拦住）。
- **提交由用户手动执行**：各任务末尾的 `git commit` 步骤只列出要提交的内容，执行者不要自动 commit。

## Review Focus

1. `echo "a;b"; echo c` → 引号内分号不切，恰 2 条。
2. `echo $(printf 'a;b'); c`、`(cd /tmp; ls)`、heredoc 体内的 `;` → 不切。
3. 不完整/非法脚本（如未闭合引号）→ 整段一条，内容不丢。
4. `a && b; c` → 2 条，且 `&&` 留在第一行内；`a | b; c` 同理。
5. 单条命令在桌面弹窗、手机面板、MCP 页三处都保持旧外观（无序号、有 `$`）。
6. 命令正文含 HTML/`<script>` → 页面按文本显示（既有 `textContent` 守护测试覆盖）。

---

### Task 1: Rust 切分器 `split_command_segments`

**Files:**
- Create: `src-tauri/src/command_exec/segments.rs`
- Modify: `src-tauri/src/command_exec/mod.rs`（加 `pub(crate) mod segments;`）

**Interfaces:**
- Produces: `pub(crate) fn split_command_segments(script: &str) -> Vec<String>`。空/全空白 → 空 `Vec`；解析失败 → `vec![script.trim().to_string()]`；每个元素已 trim、无空串。

- [ ] **Step 1: 写失败测试**

在 `segments.rs` 末尾：

```rust
#[cfg(test)]
mod tests {
    use super::split_command_segments as split;

    #[test]
    fn semicolon_separates_outside_quotes_and_substitutions() {
        assert_eq!(split("echo a; echo b"), vec!["echo a", "echo b"]);
        assert_eq!(split("echo \"a;b\"; echo c"), vec!["echo \"a;b\"", "echo c"]);
        assert_eq!(split("echo 'x;y'"), vec!["echo 'x;y'"]);
        assert_eq!(split("echo a\\; b"), vec!["echo a\\; b"]);
        assert_eq!(
            split("echo $(printf 'a;b'); echo c"),
            vec!["echo $(printf 'a;b')", "echo c"]
        );
        assert_eq!(split("(cd /tmp; ls)"), vec!["(cd /tmp; ls)"]);
        assert_eq!(
            split("if true; then echo a; fi; echo b"),
            vec!["if true; then echo a; fi", "echo b"]
        );
    }

    #[test]
    fn conditional_chains_and_pipelines_stay_inline() {
        assert_eq!(split("a && b; c"), vec!["a && b", "c"]);
        assert_eq!(split("a | b; c"), vec!["a | b", "c"]);
        assert_eq!(split("a || b"), vec!["a || b"]);
    }

    #[test]
    fn newlines_separate_top_level_statements() {
        assert_eq!(split("echo a\necho b"), vec!["echo a", "echo b"]);
        assert_eq!(split("echo a\n\necho b"), vec!["echo a", "echo b"]);
    }

    #[test]
    fn heredoc_body_is_not_split() {
        assert_eq!(
            split("cat <<'EOF'\nx;y\nEOF\necho done"),
            vec!["cat <<'EOF'\nx;y\nEOF", "echo done"]
        );
    }

    #[test]
    fn trailing_separator_and_blank_input() {
        assert_eq!(split("echo a;"), vec!["echo a"]);
        assert!(split("   \n\t ").is_empty());
    }

    #[test]
    fn unparsable_script_is_kept_whole() {
        assert_eq!(split("echo \"unterminated"), vec!["echo \"unterminated"]);
    }

    #[test]
    fn comment_only_slices_never_surface() {
        let out = split("echo a\n# note\necho b");
        assert_eq!(out.last().map(String::as_str), Some("echo b"));
        assert!(out.iter().all(|s| !s.trim_start().starts_with('#')));
    }
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cd src-tauri && cargo test --locked command_exec::segments`
Expected: 编译失败（模块/函数不存在）。

- [ ] **Step 3: 实现切分器**

`split_command_segments`：
1. `trim` 为空 → `Vec::new()`。
2. `Parser::new()` + `set_language(&tree_sitter_bash::LANGUAGE.into())`；`parse(script, None)` 返回 `None` 或根节点 `has_error()` → `vec![script.trim().to_string()]`。
3. 收集切分点（`Vec<Range<usize>>`）：
   - 从根 `program` 开始递归；只下探 `list` 节点（`list` 是 `;` / `&&` / `||` / `&` 组成的语句序列）。
   - `list` 的直接子节点里，`;` 记号 → 记录其 `byte_range()`；其余节点若是 `list` → 继续下探。
   - 根 `program` 的**第一个命名子节点之后**，每个命名子节点的 `start_byte()` 记一个零宽切分点（换行分隔）；该子节点若是 `list` 继续下探。
   - `comment` 节点不产生切分点，也不下探。
4. 按切分点排序后切原始字符串：`cursor` 从 0 开始，遇到 range 先取 `script[cursor..range.start]`，再 `cursor = range.end`；最后取 `script[cursor..]`。
5. 每段 `trim()`；丢弃空串与 `trim_start().starts_with('#')` 的纯注释段。

- [ ] **Step 4: 跑测试确认通过**

Run: `cd src-tauri && cargo test --locked command_exec::segments`
Expected: 全绿。

- [ ] **Step 5: 提交**

```bash
git add src-tauri/src/command_exec/segments.rs src-tauri/src/command_exec/mod.rs
git commit -m "feat: 审批命令按语句切分（tree-sitter，分号/换行，引号与子 shell 内不切）"
```

---

### Task 2: 交互负载携带 `commandSegments`

**Files:**
- Modify: `src-tauri/src/agent/interaction.rs`

**Interfaces:**
- Produces: `ApprovalDetail` 新字段 `command_segments: Option<Vec<String>>`（序列化为 `commandSegments`，`skip_serializing_if = "Option::is_none"`）。
- Produces（私有）: `fn command_segments_from_arguments(arguments: &serde_json::Value) -> Option<Vec<String>>` —— 取 `arguments.command` 字符串切分，**只有 >1 条**才返回 `Some`。

- [ ] **Step 1: 写失败测试**

在 `interaction.rs` 的 `mod tests` 里：

```rust
#[test]
fn command_segments_only_for_multi_command_arguments() {
    assert_eq!(
        command_segments_from_arguments(&serde_json::json!({ "command": "echo a; echo b" })),
        Some(vec!["echo a".to_string(), "echo b".to_string()])
    );
    assert_eq!(
        command_segments_from_arguments(&serde_json::json!({ "command": "echo a" })),
        None,
        "单条不编号，保持旧渲染"
    );
    assert_eq!(command_segments_from_arguments(&serde_json::json!({})), None);
    assert_eq!(
        command_segments_from_arguments(&serde_json::json!({ "command": 42 })),
        None
    );
}
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cd src-tauri && cargo test --locked command_segments_only_for_multi`
Expected: 编译失败（函数不存在）。

- [ ] **Step 3: 实现**

- `ApprovalDetail` 加字段：
  `#[serde(skip_serializing_if = "Option::is_none")] pub command_segments: Option<Vec<String>>,`
- 私有函数按 Interfaces 实现（`arguments.get("command")?.as_str()?` → `crate::command_exec::segments::split_command_segments`）。
- `request_approval` 里、构造 `ApprovalDetail` **之前**：
  `let command_segments = command_segments_from_arguments(&arguments);`
  并在结构体字面量里补 `command_segments,`。

- [ ] **Step 4: 跑测试确认通过**

Run: `cd src-tauri && cargo test --locked agent::interaction`
Expected: 全绿。

- [ ] **Step 5: 提交**

```bash
git add src-tauri/src/agent/interaction.rs
git commit -m "feat: 审批交互负载携带多条命令分段"
```

---

### Task 3: MCP 页逐条编号

**Files:**
- Modify: `src-tauri/src/mcp_server/approval_web/mod.rs`（`get_detail` 与测试）
- Modify: `src-tauri/src/mcp_server/approval_web/page.html`（DOM + CSS + JS）

**Interfaces:**
- Consumes: `crate::command_exec::segments::split_command_segments`。
- Produces: `GET /approve/{id}/detail` 响应增 `"segments": string[]`（可能为空数组；页面只在长度 >1 时使用）。

- [ ] **Step 1: 写失败测试**

把 `detail_returns_command_and_reason` 的注册命令改成多命令并断言分段：

```rust
#[tokio::test]
async fn detail_returns_command_reason_and_segments() {
    let (server, port) = started().await;
    let (id, _rx) = server.register("echo a; echo b", "命中规则：测试");
    let body: serde_json::Value = reqwest::get(format!(
        "http://127.0.0.1:{port}/approve/{id}/detail"
    ))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(body["command"], "echo a; echo b");
    assert_eq!(body["reason"], "命中规则：测试");
    assert_eq!(body["segments"], serde_json::json!(["echo a", "echo b"]));
}
```

页面守护测试追加：

```rust
assert!(
    PAGE_HTML.contains(r#"id="segments""#),
    "缺少逐条编号列表容器"
);
```

- [ ] **Step 2: 跑测试确认失败**

Run: `cd src-tauri && cargo test --locked approval_web::tests`
Expected: 失败（`segments` 缺失）。

- [ ] **Step 3: 实现**

- `get_detail` 的 JSON 增：
  `"segments": crate::command_exec::segments::split_command_segments(&p.command),`
- 页面结构与脚本：
  - `.cmd` 里拆成两个子块：`<div id="cmd-single" class="cmd-single">`（原来的 `$` + `<pre id="command">`）与 `<ol id="segments" class="segments" hidden></ol>`。
  - CSS：`.cmd-single { display:flex; align-items:flex-start; gap:8px; }`；`.segments { margin:0; padding:0; list-style:none; display:flex; flex-direction:column; gap:4px; }`；`.segments li { display:flex; align-items:flex-start; gap:8px; }`；`.segments .num { color:var(--fg-3); font-family:var(--font-mono); font-size:13px; line-height:20px; min-width:2.5ch; text-align:right; user-select:none; }`；`.segments .seg { flex:1; min-width:0; font-family:var(--font-mono); font-size:13px; line-height:20px; white-space:pre-wrap; word-break:break-word; }`。
  - 加 `[hidden] { display: none !important; }`（否则 class 的 `display:flex` 会盖过 `hidden`）。
  - `load()` 里：`var segs = Array.isArray(detail.segments) ? detail.segments : [];` 若 `segs.length > 1` → `#cmd-single` 置 `hidden`、清空并填充 `#segments`：每条用 `createElement('li')` + `span.num`（文本 `${i+1}.`）+ `code.seg`（`textContent = seg`），`#segments.hidden = false`；否则保持现状。

- [ ] **Step 4: 跑测试确认通过**

Run: `cd src-tauri && cargo test --locked approval_web::tests`
Expected: 全绿。

- [ ] **Step 5: 提交**

```bash
git add src-tauri/src/mcp_server/approval_web
git commit -m "feat: MCP 审批页多条命令逐条编号"
```

---

### Task 4: 桌面审批弹窗逐条编号

**Files:**
- Modify: `src/lib/types.ts`（`ActiveInteractionPayload.approval` 与 `ToolCallInfo`）
- Modify: `src/components/agent/GlobalInteractionOverlay.tsx`（透传）
- Modify: `src/components/agent/ApprovalDialog.tsx`（渲染）
- Test: `src/components/agent/ApprovalDialog.test.tsx`

**Interfaces:**
- Consumes: 后端 `approval.commandSegments`（`string[]`，缺省）。
- Produces: `ToolCallInfo.commandSegments?: string[]`。

- [ ] **Step 1: 写失败测试**

在 `ApprovalDialog.test.tsx` 追加：

```tsx
it('多条命令逐条编号展示', () => {
  render(true, true, {
    ...TOOL_CALL,
    arguments: { command: 'echo a; echo b' },
    commandSegments: ['echo a', 'echo b'],
  });
  const lines = Array.from(container.querySelectorAll('ol > li'));
  expect(lines).toHaveLength(2);
  expect(lines[0].textContent).toContain('1.');
  expect(lines[0].textContent).toContain('echo a');
  expect(lines[1].textContent).toContain('2.');
  expect(lines[1].textContent).toContain('echo b');
});

it('单条命令保持 $ 提示、不出现编号列表', () => {
  render();
  expect(container.querySelector('ol > li')).toBeNull();
  expect(container.textContent).toContain('$');
});
```

- [ ] **Step 2: 跑测试确认失败**

Run: `pnpm test src/components/agent/ApprovalDialog.test.tsx`
Expected: 第一条失败（没有 `ol > li`）。

- [ ] **Step 3: 实现**

- `types.ts`：`ActiveInteractionPayload.approval` 加 `commandSegments?: string[];`；`ToolCallInfo` 加 `/** 多条命令的逐条分段（后端切好；单条时不带）。 */ commandSegments?: string[];`
- `GlobalInteractionOverlay.tsx` 的 `toolCall={{...}}` 补 `commandSegments: current.approval.commandSegments,`。
- `ApprovalDialog.tsx` 的命令块：`const commandSegments = toolCall.commandSegments;` 当 `commandSegments && commandSegments.length > 1` 时，渲染
  `<ol className="px-3 py-2 space-y-1">`，每条 `<li className="flex items-start gap-2"><span className="shrink-0 min-w-[2.5ch] text-right font-mono text-meta tabular-nums text-fg-tertiary select-none">{i + 1}.</span><code className="flex-1 min-w-0 font-mono text-meta text-fg whitespace-pre-wrap break-words leading-relaxed">{seg}</code></li>`；
  否则保持现有 `$ + <code>{cleanedCmd.main}</code>` 分支不动。`extras` 与 `description` 的展示无论哪种分支都照旧。

- [ ] **Step 4: 跑测试确认通过**

Run: `pnpm test src/components/agent/ApprovalDialog.test.tsx`
Expected: 全绿。

- [ ] **Step 5: 提交**

```bash
git add src/lib/types.ts src/components/agent/GlobalInteractionOverlay.tsx src/components/agent/ApprovalDialog.tsx src/components/agent/ApprovalDialog.test.tsx
git commit -m "feat: 桌面审批弹窗多条命令逐条编号"
```

---

### Task 5: 手机审批面板逐条编号

**Files:**
- Modify: `src/mobile/MobileGlobalInteractionOverlay.tsx`（透传）
- Modify: `src/mobile/MobileApprovalSheet.tsx`（渲染）
- Test: `src/mobile/MobileApprovalSheet.test.tsx`

**Interfaces:**
- Consumes: `ToolCallInfo.commandSegments`（Task 4 产出）。

- [ ] **Step 1: 写失败测试**

在 `MobileApprovalSheet.test.tsx` 追加（`render` 的第二参是 `toolCall`）：

```tsx
it('多条命令逐条编号展示', () => {
  render(true, {
    ...TOOL_CALL,
    arguments: { command: 'echo a; echo b' },
    commandSegments: ['echo a', 'echo b'],
  });
  const lines = Array.from(container.querySelectorAll('ol > li'));
  expect(lines).toHaveLength(2);
  expect(lines[0].textContent).toContain('1.');
  expect(lines[0].textContent).toContain('echo a');
  expect(lines[1].textContent).toContain('2.');
  expect(lines[1].textContent).toContain('echo b');
});
```

- [ ] **Step 2: 跑测试确认失败**

Run: `pnpm test src/mobile/MobileApprovalSheet.test.tsx`
Expected: 失败（没有 `ol > li`）。

- [ ] **Step 3: 实现**

- `MobileGlobalInteractionOverlay.tsx` 的 `toolCall={{...}}` 补 `commandSegments: current.approval.commandSegments,`。
- `MobileApprovalSheet.tsx`：命令块与 Task 4 同样的分支（`commandSegments?.length > 1` → `<ol className="space-y-1 px-3 py-2">`，`li` 里序号 `min-w-[2.5ch] text-right tabular-nums text-fg-tertiary`，正文 `code` 用 `flex-1 min-w-0 break-words whitespace-pre-wrap font-mono text-meta leading-relaxed text-fg`）；否则保持现有 `$` 块。手机端字号沿用 `text-meta`（手机平台整体上调一档由 `data-marcel-platform` 负责）。

- [ ] **Step 4: 跑测试确认通过**

Run: `pnpm test src/mobile/MobileApprovalSheet.test.tsx`
Expected: 全绿。

- [ ] **Step 5: 提交**

```bash
git add src/mobile/MobileGlobalInteractionOverlay.tsx src/mobile/MobileApprovalSheet.tsx src/mobile/MobileApprovalSheet.test.tsx
git commit -m "feat: 手机审批面板多条命令逐条编号"
```

---

## 自检记录

- **Spec 覆盖**：切分器（Task 1）、GUI 负载（Task 2）、MCP（Task 3）、桌面（Task 4）、手机（Task 5）；单条不变在三处各自的回归测试里。
- **类型一致性**：`commandSegments`（TS）/ `command_segments`（Rust，serde camelCase 输出 `commandSegments`）/ `segments`（MCP `/detail`）三处命名在各自任务里一致。
- **Review Focus 落点**：1/2/3/4 → Task 1 的测试；5 → Task 3 的页面守护 + Task 4/5 的单条回归；6 → 既有页面 `textContent` 守护测试。
