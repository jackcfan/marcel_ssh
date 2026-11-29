# 连接级「自动保活」Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给保存的连接增加一个默认关闭的「自动保活」开关；开启后，该连接打开的每个 SSH 会话由后端每 3 分钟在独立 exec 通道执行一次无副作用命令，避免被堡垒机/服务器按空闲断开。

**Architecture:** 开关值作为 `SavedConnection.keepAlive` 持久化，并随 `ConnectionConfig` 传到 Rust 侧；`connect_inner` 登记会话后为该会话 spawn 一个带 generation 校验的后台心跳任务，用独立 exec 通道发请求，不碰交互式终端频道。桌面与移动表单各加一行开关，共用同一份表单派生逻辑。

**Tech Stack:** React + TypeScript（桌面/移动共用 `connectionFormModel`）、Vitest + React Testing Library、Rust + Tauri + russh 0.60、Tokio。

**Spec:** `docs/superpowers/specs/2026-11-29-auto-keepalive-design.md`

## Global Constraints

- 心跳间隔固定 **180 秒（3 分钟）**，常量名 `KEEP_ALIVE_INTERVAL`；不做间隔 UI。
- 开关默认 **关闭**；旧数据（无字段）读出来必须是 false。
- 保活请求只能走**独立 exec 通道**，绝不向用户交互式 shell 注入输入、也不向终端发输出事件。
- 不区分连接类型：普通 SSH、跳板机、堡垒机、有头/无头会话一律支持。
- `SavedConnection.keepAlive` 在 TS 中为 `boolean | undefined`：未开启时省略字段；Rust 侧用 `#[serde(default)]`。
- **本仓库由用户自行提交：不要执行 `git commit` / `git add`，每个任务只跑测试与检查。**
- 文案固定：开关标题「自动保活」，说明「每 3 分钟在后台发送一次保活请求，避免堡垒机或服务器因空闲断开连接。」

## Review Focus

- 旧连接（无 `keepAlive`）编辑保存后不能把已开启的保活重置为关；默认必须是关。→ Task 1 的表单模型与 Rust serde 测试。
- 堡垒机连接也必须显示开关并把值落盘（`buildSavedConnection` 的堡垒机分支）。→ Task 1 测试 + Task 2/3 的组件测试。
- 重连后保活必须继续（`ssh_reconnect` 从保存的连接装配配置）。→ Task 4 的 builder 代码贯通 + Task 5 的 generation 校验。
- 会话断开或重连换代后，后台任务必须自行停止，不能继续对死连接发请求。→ Task 5 的 `keep_alive_should_stop` 单测 + generation 判定。
- 保活不能污染终端（无输入注入、无输出事件）。→ Task 5 只使用独立 exec 通道。

---

### Task 1: 数据字段与表单派生

**Files:**
- Modify: `src/lib/types.ts`（`SavedConnection`，约 272 行）
- Modify: `src/lib/connectionFormModel.ts`
- Modify: `src-tauri/src/config/connections.rs`
- Test: `src/lib/connectionFormModel.test.ts`
- Test: `src-tauri/src/config/connections.rs`（文件内 `#[cfg(test)] mod tests`）

**Interfaces:**
- Produces: `SavedConnection.keepAlive?: boolean`（TS）
- Produces: `ConnectionFormDraft.keepAlive: boolean`（必填，逼两个表单都传）
- Produces: `buildSavedConnection()` 在两个分支都输出 `keepAlive: true` 或 `undefined`
- Produces: Rust `SavedConnection.keep_alive: bool`（camelCase `keepAlive`，`#[serde(default)]`）
- Consumes: 无

- [ ] **Step 1: 写失败的 TS 测试**

在 `src/lib/connectionFormModel.test.ts` 的 `buildSavedConnection` describe 内追加：

```ts
it('自动保活默认关闭，开启后落盘为 true', () => {
  expect(buildSavedConnection({ ...validValues }).keepAlive).toBeUndefined();
  expect(
    buildSavedConnection({ ...validValues, keepAlive: true }).keepAlive,
  ).toBe(true);
});

it('堡垒机分支同样落盘自动保活', () => {
  const saved = buildSavedConnection({
    ...validValues,
    connectionType: 'bastion',
    bastionHost: '10.11.0.3',
    bastionUsername: 'gang.wu',
    keepAlive: true,
  });
  expect(saved.keepAlive).toBe(true);
});
```

同时把 `validValues`（约 14 行）加上 `keepAlive: false,`。

- [ ] **Step 2: 运行测试确认失败**

Run: `npx vitest run src/lib/connectionFormModel.test.ts`
Expected: FAIL —— `keepAlive` 不存在于 `ConnectionFormDraft` / 结果对象上（或断言为 undefined 失败）。

- [ ] **Step 3: 实现 TS 数据模型**

- `src/lib/types.ts` 的 `SavedConnection` 末尾追加：

```ts
/** 自动保活：开启后后台每 3 分钟对每个在线会话发一次请求。旧数据没有 = 关闭。 */
keepAlive?: boolean;
```

- `src/lib/connectionFormModel.ts` 的 `ConnectionFormDraft` 在 `tags` 后追加 `keepAlive: boolean;`。
- `buildSavedConnection` 的**两个返回分支**都追加 `keepAlive: draft.keepAlive || undefined,`（放在 `tags` 之后）。

- [ ] **Step 4: 运行 TS 测试确认通过**

Run: `npx vitest run src/lib/connectionFormModel.test.ts`
Expected: PASS

- [ ] **Step 5: 写失败的 Rust 测试**

在 `src-tauri/src/config/connections.rs` 的 tests mod 内追加：

```rust
#[test]
fn keep_alive_defaults_to_false_for_old_data() {
    let json = r#"{"id":"c","name":"n","host":"h","port":22,"username":"u","authMethod":"Password"}"#;
    let parsed: SavedConnection = serde_json::from_str(json).unwrap();
    assert!(!parsed.keep_alive);
}

#[test]
fn keep_alive_round_trips_true() {
    let json = r#"{"id":"c","name":"n","host":"h","port":22,"username":"u","authMethod":"Password","keepAlive":true}"#;
    let parsed: SavedConnection = serde_json::from_str(json).unwrap();
    assert!(parsed.keep_alive);
}
```

- [ ] **Step 6: 运行 Rust 测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml config::connections::tests::keep_alive`
Expected: 编译失败，`SavedConnection` 没有 `keep_alive` 字段。

- [ ] **Step 7: 实现 Rust 字段**

- `SavedConnection` 在 `tags` 后追加：

```rust
/// 自动保活：开启后后台每 3 分钟对每个在线会话发一次请求。旧数据没有 = 关闭。
#[serde(default)]
pub keep_alive: bool,
```

- 同文件测试 helper `fn conn(...) -> SavedConnection` 的字面量里补 `keep_alive: false,`。

- [ ] **Step 8: 运行 Rust 测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml config::connections::tests`
Expected: PASS

---

### Task 2: 桌面连接表单开关

**Files:**
- Modify: `src/components/connection/ConnectionForm.tsx`
- Test: `src/components/connection/ConnectionForm.test.tsx`

**Interfaces:**
- Consumes: `ConnectionFormDraft.keepAlive`（Task 1）、`SavedConnection.keepAlive`（Task 1）
- Produces: 桌面开关，`role="switch"` 且 `aria-label="自动保活"`

- [ ] **Step 1: 写失败的组件测试**

在 `ConnectionForm.test.tsx` 追加一个 describe：

```tsx
describe('自动保活开关', () => {
  it('默认关闭；开启后保存为 true', async () => {
    await render();
    const toggle = container.querySelector(
      '[role="switch"][aria-label="自动保活"]',
    ) as HTMLButtonElement;
    expect(toggle).toBeTruthy();
    expect(toggle.getAttribute('aria-checked')).toBe('false');

    await act(async () => toggle.click());
    await act(async () => buttonByText('保存').click());

    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave.mock.calls[0][0].keepAlive).toBe(true);
  });

  it('编辑已开启保活的连接时开关为开，保存保留', async () => {
    await render({ ...PRIVATE_KEY_CONN, keepAlive: true });
    const toggle = container.querySelector(
      '[role="switch"][aria-label="自动保活"]',
    ) as HTMLButtonElement;
    expect(toggle.getAttribute('aria-checked')).toBe('true');

    await act(async () => buttonByText('保存').click());
    expect(onSave.mock.calls[0][0].keepAlive).toBe(true);
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `npx vitest run src/components/connection/ConnectionForm.test.tsx`
Expected: FAIL —— 找不到 `[aria-label="自动保活"]` 的 switch。

- [ ] **Step 3: 实现**

- 导入 `Toggle`：`import Toggle from '@/components/ui/Toggle';`
- 状态：`const [keepAlive, setKeepAlive] = useState(connection?.keepAlive ?? false);`
- `buildSaved()` 传给 `buildSavedConnection` 的 draft 里加 `keepAlive,`。
- 在 `<TagInput value={tags} onChange={setTags} />`（约 730 行）之后、跳板机区块之前插入：

```tsx
<div className="flex items-center justify-between gap-3 rounded-xl border border-field-edge px-3 py-2.5">
  <div className="min-w-0">
    <p className="text-body font-medium text-fg">自动保活</p>
    <p className="mt-0.5 text-meta text-fg-tertiary">
      每 3 分钟在后台发送一次保活请求，避免堡垒机或服务器因空闲断开连接。
    </p>
  </div>
  <Toggle checked={keepAlive} onChange={setKeepAlive} ariaLabel="自动保活" />
</div>
```

- [ ] **Step 4: 运行测试确认通过**

Run: `npx vitest run src/components/connection/ConnectionForm.test.tsx`
Expected: PASS

---

### Task 3: 移动连接表单开关

**Files:**
- Modify: `src/mobile/MobileConnectionForm.tsx`
- Test: `src/mobile/MobileConnectionForm.test.tsx`

**Interfaces:**
- Consumes: `ConnectionFormDraft.keepAlive`（Task 1）、`SavedConnection.keepAlive`（Task 1）
- Produces: 移动开关，`role="switch"` 且 `aria-label="自动保活"`

- [ ] **Step 1: 写失败的组件测试**

在 `MobileConnectionForm.test.tsx` 追加：

```tsx
describe('自动保活开关', () => {
  it('默认关闭；开启后保存为 true', async () => {
    await render();
    const toggle = document.querySelector(
      '[role="switch"][aria-label="自动保活"]',
    ) as HTMLButtonElement;
    expect(toggle).toBeTruthy();
    expect(toggle.getAttribute('aria-checked')).toBe('false');

    await act(async () => toggle.click());
    await act(async () => buttonByText('保存').click());

    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave.mock.calls[0][0].keepAlive).toBe(true);
  });

  it('编辑已开启保活的连接时开关为开，保存保留', async () => {
    await render({ ...PRIVATE_KEY_CONN, keepAlive: true });
    const toggle = document.querySelector(
      '[role="switch"][aria-label="自动保活"]',
    ) as HTMLButtonElement;
    expect(toggle.getAttribute('aria-checked')).toBe('true');

    await act(async () => buttonByText('保存').click());
    expect(onSave.mock.calls[0][0].keepAlive).toBe(true);
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `npx vitest run src/mobile/MobileConnectionForm.test.tsx`
Expected: FAIL —— 找不到 `[aria-label="自动保活"]` 的 switch。

- [ ] **Step 3: 实现**

- 状态：`const [keepAlive, setKeepAlive] = useState(false);`
- 在 `useEffect`（`if (!open) return;` 那个，约 130 行）里加 `setKeepAlive(connection?.keepAlive ?? false);`
- `buildSaved()` 的 draft 里加 `keepAlive,`。
- 在「分组（可选）」`</Field>`（约 821 行）之后插入：

```tsx
<div className="flex items-center justify-between gap-3 rounded-xl border border-edge-subtle bg-surface/40 px-3 py-3">
  <div className="min-w-0">
    <p className="text-body font-medium text-fg-secondary">自动保活</p>
    <p className="mt-0.5 text-caption leading-relaxed text-fg-tertiary">
      每 3 分钟在后台发送一次保活请求，避免堡垒机或服务器因空闲断开连接。
    </p>
  </div>
  <button
    type="button"
    role="switch"
    aria-checked={keepAlive}
    aria-label="自动保活"
    onClick={() => setKeepAlive((v) => !v)}
    className={`relative inline-flex h-5 w-9 flex-shrink-0 items-center rounded-full transition-colors ${
      keepAlive ? 'bg-indigo-600' : 'bg-zinc-700'
    }`}
  >
    <span
      className={`inline-block h-3.5 w-3.5 transform rounded-full bg-white transition-transform ${
        keepAlive ? 'translate-x-[18px]' : 'translate-x-0.5'
      }`}
    />
  </button>
</div>
```

- [ ] **Step 4: 运行测试确认通过**

Run: `npx vitest run src/mobile/MobileConnectionForm.test.tsx`
Expected: PASS

---

### Task 4: 运行时连接配置贯通

**Files:**
- Modify: `src/lib/types.ts`（`ConnectionConfig`，约 205 行）
- Modify: `src/lib/connectFlow.ts:168-175` 与 `src/lib/connectFlow.ts:490-500`
- Modify: `src-tauri/src/ssh/manager.rs`（`ConnectionConfig` 与 `Debug`）
- Modify: `src-tauri/src/commands/ssh.rs:206`（堡垒机）与 `:610`（普通）
- Modify: `src-tauri/src/mcp_server/external_executor.rs:293`
- Modify: `src-tauri/src/multi_host/mod.rs:291`
- Modify: `src-tauri/src/eval_runner.rs:696`
- Modify: `src-tauri/src/sync/tests/live.rs:112` 与 `:262`
- Test: `src/lib/connectFlow.test.ts`

**Interfaces:**
- Consumes: `SavedConnection.keepAlive`（Task 1）、`SavedConnection.keep_alive`（Task 1）
- Produces: TS `ConnectionConfig.keepAlive?: boolean`；Rust `ConnectionConfig.keep_alive: bool`（`#[serde(default)]`）
- Produces: `build_saved_connection_config` / `build_bastion_connection_config` 把 `saved.keep_alive` 原样传出

- [ ] **Step 1: 写失败的 TS 测试**

在 `src/lib/connectFlow.test.ts` 追加：

```ts
it('把保存的自动保活开关带进运行时配置', async () => {
  const { deps, flow } = setup();
  await flow.doConnect({ ...conn, keepAlive: true });
  expect(deps.connect).toHaveBeenCalledWith(
    expect.objectContaining({ keepAlive: true }),
  );
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `npx vitest run src/lib/connectFlow.test.ts`
Expected: FAIL —— 传给 `connect` 的配置里没有 `keepAlive`。

- [ ] **Step 3: 实现 TS 侧**

- `ConnectionConfig`（`src/lib/types.ts`）在 `connectionId?: string;` 后追加：

```ts
/** 自动保活：每条由此配置建立的会话都会起一个 3 分钟心跳。缺省 = 关闭。 */
keepAlive?: boolean;
```

- `src/lib/connectFlow.ts` 两处 `const config: ConnectionConfig = { ... }` 都追加 `keepAlive: conn.keepAlive,`（第二处变量名是 `connection`）。

- [ ] **Step 4: 运行 TS 测试确认通过**

Run: `npx vitest run src/lib/connectFlow.test.ts`
Expected: PASS

- [ ] **Step 5: 实现 Rust 侧字段与所有构造点**

- `src-tauri/src/ssh/manager.rs` 的 `ConnectionConfig` 追加：

```rust
/// 自动保活：连接登记后起一个 3 分钟心跳任务。缺省 = 关闭。
#[serde(default)]
pub keep_alive: bool,
```

- 同文件 `impl fmt::Debug for ConnectionConfig` 追加 `.field("keep_alive", &self.keep_alive)`。
- `src-tauri/src/commands/ssh.rs` 两个 builder 的 `ConnectionConfig` 字面量都加 `keep_alive: saved.keep_alive,`。
- `src-tauri/src/mcp_server/external_executor.rs:293` 与 `src-tauri/src/multi_host/mod.rs:291` 加 `keep_alive: saved.keep_alive,`。
- `src-tauri/src/eval_runner.rs:696`、`src-tauri/src/sync/tests/live.rs:112` / `:262` 加 `keep_alive: false,`。

- [ ] **Step 6: 编译验证**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: 编译通过（所有 `ConnectionConfig { ... }` 字面量都已补齐）。
Run: `npx tsc --noEmit`
Expected: 类型检查通过。

---

### Task 5: 后端 3 分钟保活任务

**Files:**
- Modify: `src-tauri/src/ssh/manager.rs`（`connect_inner` 登记会话后；文件末尾新增 `spawn_keep_alive`）

**Interfaces:**
- Consumes: `ConnectionConfig.keep_alive`（Task 4）
- Produces: `const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(180);`
- Produces: `fn spawn_keep_alive(session_id: String, handle: Arc<TokioMutex<client::Handle<Client>>>, connections: Arc<RwLock<HashMap<String, Arc<SshConnection>>>>, generation: u64)`

- [ ] **Step 1: 写失败的生命周期判定测试**

在 `src-tauri/src/ssh/manager.rs` 的 tests mod 内追加：

```rust
#[test]
fn keep_alive_stops_on_disconnect_or_new_generation() {
    assert!(keep_alive_should_stop(None, 1));
    assert!(keep_alive_should_stop(Some(2), 1));
    assert!(!keep_alive_should_stop(Some(1), 1));
}
```

Run: `cargo test --manifest-path src-tauri/Cargo.toml ssh::manager::tests::keep_alive_stops`
Expected: 编译失败，函数不存在。

- [ ] **Step 2: 实现判定函数**

```rust
/// 会话已断开（None）或已被重连换代（generation 不同）→ 心跳应停止。
fn keep_alive_should_stop(current_generation: Option<u64>, generation: u64) -> bool {
    current_generation != Some(generation)
}
```

Run: `cargo test --manifest-path src-tauri/Cargo.toml ssh::manager::tests::keep_alive_stops`
Expected: PASS

- [ ] **Step 3: 在 `connect_inner` 中接入**

在 `emit_event(SshStatus::Connected)`（约 398 行）之后、`let Some(channel) = channel else { ... }` 之前插入：

```rust
if config.keep_alive {
    spawn_keep_alive(
        session_id.clone(),
        shared_handle.clone(),
        self.connections.clone(),
        generation,
    );
}
```

- [ ] **Step 4: 实现 `spawn_keep_alive`**

在 `manager.rs` 末尾（`spawn_sftp_reaper` 附近）追加：

```rust
/// 「自动保活」的心跳间隔：用户按堡垒机约 3 分钟空闲断开设的节奏。
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(180);

/// 为开启「自动保活」的会话起后台心跳。
///
/// 每 [`KEEP_ALIVE_INTERVAL`] 在**独立的 exec 通道**执行一条无副作用命令，制造真实的
/// 命令往返——配置里固定的 30 秒协议层 keepalive 对按「无命令活动」踢人的堡垒机不生效。
/// **不碰用户的交互式频道**：绝不向终端注入输入，也不向终端发任何输出事件。
/// 会话断开或重连换代（generation 变化）后自行退出。
fn spawn_keep_alive(
    session_id: String,
    handle: Arc<TokioMutex<client::Handle<Client>>>,
    connections: Arc<RwLock<HashMap<String, Arc<SshConnection>>>>,
    generation: u64,
) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(KEEP_ALIVE_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // interval 的第一次 tick 立即返回：先吃掉它，等满一个周期再发第一条心跳。
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let current = {
                let guard = connections.read().await;
                guard.get(&session_id).map(|conn| conn.generation)
            };
            if keep_alive_should_stop(current, generation) {
                break;
            }

            let sent = {
                let guard = handle.lock().await;
                match guard.channel_open_session().await {
                    Ok(channel) => {
                        let sent = channel.exec(false, b"echo".to_vec()).await;
                        let _ = channel.eof().await;
                        let _ = channel.close().await;
                        sent
                    }
                    Err(err) => Err(err),
                }
            };

            if let Err(err) = sent {
                // 服务器可能限制 / 拒绝 exec 通道：退回协议层 keepalive，至少还是一次往返。
                log::debug!("自动保活 exec 通道失败（{}），退回协议层 keepalive", err);
                let guard = handle.lock().await;
                if let Err(err) = guard.send_keepalive(true).await {
                    log::debug!("会话 {} 自动保活失败，停止心跳: {}", session_id, err);
                    break;
                }
            }
        }
    });
}
```

- [ ] **Step 5: 编译与既有测试**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: 通过。
Run: `cargo test --manifest-path src-tauri/Cargo.toml --no-run`
Expected: 测试目标编译通过。

- [ ] **Step 6: 手工验证（无法自动化的部分）**

对一条开启保活的堡垒机连接：
1. 正常连接，确认终端无任何额外输出、无输入被注入。
2. 静置超过 6 分钟（覆盖至少两次心跳），确认连接仍在线。
3. 关闭开关后重连，确认行为回到原样。
4. 若堡垒机拒绝 exec 通道导致仍被踢：查看日志中的「自动保活 exec 通道失败」并回到设计文档重新评估活动形式。

---

### Task 6: 全量验证

**Files:** 无（只跑命令）

- [ ] **Step 1: 前端全量测试**

Run: `npm test`
Expected: 全部 PASS。

- [ ] **Step 2: 类型检查**

Run: `npx tsc --noEmit`
Expected: 无错误。

- [ ] **Step 3: Rust 检查**

Run: `cargo check --manifest-path src-tauri/Cargo.toml`
Expected: 通过。

- [ ] **Step 4: 生产构建（可选，前端）**

Run: `npm run build`
Expected: 构建成功（会先跑 `scripts/sync-zcode-model-catalog.mjs`，与本次改动无关）。
