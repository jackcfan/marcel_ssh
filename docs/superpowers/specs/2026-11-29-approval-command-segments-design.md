# 审批弹窗：多条命令逐条编号展示

## 意图

一次执行的命令常常是多条拼在一起（`a; b; c`），现在审批弹窗把它当成一整段显示，用户很难逐条看清每一条要做什么。改成：解析出多条命令后**一行一条、带编号**。

覆盖两种模式：**GUI**（桌面 `ApprovalDialog` 与手机 `MobileApprovalSheet`）与 **MCP**（无头审批页）。

## 目标 / 非目标

- 目标：
  1. 用真正的 shell 语法切分（引号、`$(...)`、子 shell、heredoc 内的 `;` 不切）。
  2. 切分符：`;` 与换行（无条件语句分隔符）。`&&` / `||` / `|` **不拆**——它们是条件链与管道，拆行会误导执行顺序与依赖关系。
  3. 只有一条时不编号，保持现在的 `$ 命令` 外观。
- 非目标：不改审批判定、不改命令执行、不做语法高亮。
- 反目标：把 `a && b` 展示成两条独立命令；把 `"a;b"` 里的分号切出来；前后端各写一套切分逻辑导致口径漂移。

## 备选方案

1. **TS + 页面 JS 各写一份状态机**：两套实现、两套测试，必然漂移。否。
2. **MCP 用 Rust、GUI 用 TS**：同样两套。否。
3. **一份 Rust 切分器，两处消费**（选定）：GUI 由交互负载携带 `commandSegments`，MCP 由 `/detail` 返回 `segments`。只有一份实现、一份测试表。

## 设计

### 切分器（Rust，新模块 `command_exec/segments.rs`）

`pub fn split_command_segments(script: &str) -> Vec<String>`

用 `tree-sitter-bash`（`sudo_script.rs` 已在用）解析后按字节偏移切分：

- 收集「切分点」：
  - `;` 记号，且其祖先链只有 `program` / `list`（`list` 就是 `;`/`&&`/`||`/`&` 组成的语句序列）——`&&` / `||` 只当分隔符位置、不产生切分。
  - `program` 顶层相邻语句的起点（换行分隔）。
- 按切分点从**原始字符串**取片段（因此 `&&`、管道、重定向原样留在行内），trim，丢掉空片段与纯注释片段。
- 解析失败（语法错误 / 不完整脚本）：整段作为一条，绝不吞内容。
- 空 / 全空白：返回空 `Vec`。

### 后端消费

- `ApprovalDetail` 增 `command_segments: Option<Vec<String>>`（camelCase → `commandSegments`）。在 `request_approval` 里从 `arguments.command`（字符串）算出来；**只有 >1 条时**才带这个字段（单条保持前端旧渲染）。
- MCP `GET /approve/{id}/detail` 的响应增 `"segments": [...]`（总是给，空则给只有原始命令的单元素）。

### 前端消费

- `ApprovalDialog.tsx` / `MobileApprovalSheet.tsx`：命令块原本是 `$ + <code>main</code>`；当 `commandSegments` 存在且 >1 时改渲染有序列表：每行「序号（tabular-nums）+ 命令正文（monospace，可换行）」，去掉 `$`。单条路径完全不变。
- MCP `page.html`：`detail.segments.length > 1` 时渲染同样的有序列表（`createElement` + `textContent`，保持禁 `innerHTML`），否则原 `$` 块。

### 编号样式

`1.` `2.` … 固定在左侧一列，命令正文 monospace 可换行；不显示 `$`（序号承担装订线）。

### 测试

- Rust：`segments` 的表驱动测试，至少覆盖——`a; b`、`echo "a;b"; c`、`echo 'x;y'`、`echo a\; b`、`echo $(printf 'a;b'); c`、`(cd /tmp; ls)`、`if true; then echo a; fi; echo b`、`a && b; c`、`a | b; c`、heredoc 体内分号、换行分隔、尾随 `;`、空串、语法错误。
- Rust：`command_arguments_segments(&Value)` 纯函数测试（非字符串 / 空白 / 单条 → None）。
- Rust：MCP `/detail` 返回 `segments` 的断言。
- 前端：`ApprovalDialog.test.tsx` 与 `MobileApprovalSheet.test.tsx` 各加一条「>1 条显示 1./2.」与既有单条不回归。
- 页面静态守护测试：断言页面含有序列表容器且仍无 `innerHTML`。

## 留给实现者

- 列表的间距/颜色细节按现有设计令牌取（`text-meta` / `font-mono` / `text-fg` / `text-fg-tertiary`）。
- 序号列宽（固定 `1ch` 还是右对齐）与长命令的缩进对齐方式，按观感定。
