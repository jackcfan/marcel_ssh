# 远端文件操作去 SFTP 化 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 会话内的全部远端文件功能（GUI 文件管理器、Agent 文件工具、MCP `sftp_*` 工具）改走 shell，不再使用 SFTP 协议，从而在 SFTP 被 chroot 的服务器上与终端看到同一棵目录树。

**Architecture:** 元数据走每条连接一个常驻 `sh`（NUL 分帧请求-响应，取代 `path_shell`）；文件正文与长任务走每次独占一条 exec 通道（`cat` 下载、`head -c` + 校验提交上传、`rm -rf`）。独占通道的命令行单行化、路径八进制编码，与登录 shell 种类无关。SFTP 入口收窄到同步模块，由编译器把关。

**Tech Stack:** Rust（russh 0.60、tokio、async-trait）、POSIX sh；Tauri 2 命令层不变。

**Spec:** `docs/superpowers/specs/2026-12-01-shell-file-backend-design.md`

## Global Constraints

- **禁止**自动 `git add` / `git commit` / `git push`（CLAUDE.md）。每个任务末尾是「检查点」：只跑测试和 clippy；提交仅在用户明确要求时执行。
- Rust 工具链 `1.95.0`；验证命令：`cd src-tauri && cargo test --locked <过滤>`、`cargo clippy --locked --all-targets`（不能新增 error）。
- 真实 `sh` 的测试一律 `#[cfg(unix)]`；CI 跑 Windows，必须有不依赖 sh 的纯逻辑 / 假通道测试覆盖同一行为。
- 对外契约不变：Tauri 命令名、参数、返回结构；MCP 工具名；事件 `sftp-download-progress{downloadId,written,total}`、`sftp-download-done{downloadId}`、`sftp-upload-progress{uploadId,written,total}`、`sftp-upload-done{uploadId}`。不新增 Tauri 命令（`plugin_guarded_handler!` 不动）。
- 路径先过 `validate_sftp_remote_path`。常驻 shell 用 `shell_escape`；独占 exec 通道一律用 `octal_arg` 编码，脚本体单行、不含 `'` 与 `!`。
- 不做 SFTP 兜底。`sync/storage/sftp.rs` 行为不变（只改它拿 SFTP 的方式，见 Task 12）；`remote_sidecar_path` 保留（同步在用）。
- 前端 `modeToString` 依赖 `mode` 里的 `S_IFMT` 类型位（`0o040000` 目录、`0o120000` 链接、`0o100000` 普通文件）：shell 后端返回的 `mode` 必须带类型位。
- 常量：`IDLE_EVICTION` 180s（复用 `sftp_shared`）；元数据请求超时 15s；常驻 shell 启动就绪超时 10s；传输「无数据进展」超时 120s；取消上传后等待远端退出 5s；`LONG_TASK_TIMEOUT` 1800s（与现有 `REMOTE_TASK_TIMEOUT` 同值，后者改为引用前者）；编辑器 2MB；预览 50MB。
- 注释、错误文案用中文，注释写「为什么」。

## Review Focus

1. **符号链接与悬空链接出现在列表里**：指向目录的链接 `is_dir=true, is_symlink=true, mode` 类型位为链接；悬空链接 `is_dir=false, is_file=false, is_symlink=true`，不能从列表里消失。→ Task 2 `ls_reports_symlinks_and_dangling_links`。
2. **上传中途取消 / 断线后，远端目标文件逐字节不变，且不留 sidecar**。→ Task 5 `wrapper_short_input_keeps_target_and_removes_sidecar`。
3. **路径含换行、尾部换行、单引号、`%`、`\`、空格、中文**：list / stat / 上传 / 下载 / 递归删除都按原样处理。→ Task 1 `octal_arg_roundtrip_through_real_sh`、Task 2 `real_sh_handles_hostile_names`、Task 5 `wrapper_uploads_to_hostile_path`。
4. **上万条目的目录在没有 GNU find 的远端（busybox / BSD）**：在 15s 请求超时内列完，且与逐个 stat 结果一致。→ Task 2 `posix_lister_handles_large_directory`。
5. **exec 被 ForceCommand / 堡垒机替换**：报出明确错误，不会挂住到超时之后还占着锁。→ Task 4 `start_classifies_replaced_command` / `start_times_out_without_ready`。

---

## 文件结构

新增：
- `src-tauri/src/ssh/shell_script.rs` — 纯函数：八进制参数编码、单行 `sh -c` 命令拼装、删除目标规范化。
- `src-tauri/src/ssh/shell_fs/mod.rs` — 常驻 shell 运行时：启动探测、请求 / 重试、对外 API。
- `src-tauri/src/ssh/shell_fs/protocol.rs` — 纯协议：请求行、回复截取、记录解析、错误映射。
- `src-tauri/src/ssh/shell_fs/init.sh` — 常驻 shell 初始化脚本（`include_str!`）。
- `src-tauri/src/ssh/shell_transfer/mod.rs` — 独占通道 API：`download` / `read_all` / `upload` / `write_all` / `run_long` / `remove_recursive`。
- `src-tauri/src/ssh/shell_transfer/channel.rs` — `ExecChannel` trait、russh 实现、测试用假通道。
- `src-tauri/src/ssh/shell_transfer/upload.sh`、`commit.sh` — 上传 wrapper 与两阶段提交脚本（`include_str!`，以 `;` 结尾逐句书写，由 `sh_command` 压成单行）。

修改：`ssh/mod.rs`、`ssh/session.rs`、`ssh/manager.rs`、`ssh/sftp_shared.rs`（仅文档）、`commands/path_complete.rs`、`commands/sftp.rs`、`commands/sftp_paste.rs`、`commands/sftp_folder_upload.rs`、`commands/sftp_sysopen.rs`、`agent/tools/file_ops.rs`、`agent/tools/sftp_probe.rs`、`agent/tools/sftp_transfer.rs`、`mcp_server/sftp_ops.rs`、`sync/storage/sftp.rs`。

删除：`ssh/path_shell.rs`、`SshManager::open_sftp_raw`。

---

### Task 1: shell 脚本纯函数（编码 / 命令拼装 / 删除目标）

**Files:**
- Create: `src-tauri/src/ssh/shell_script.rs`
- Modify: `src-tauri/src/ssh/mod.rs`（`pub(crate) mod shell_script;`）

**Interfaces:**
- Produces:
  - `pub(crate) fn octal_arg(s: &str) -> String` — 每个字节编码成 `\ooo`，外包单引号：`"/a"` → `'\057\141'`。
  - `pub(crate) fn decode_arg(var: &str, n: usize) -> String` — 返回 `var=$(printf "$n"; printf x); var=${var%x};`。
  - `pub(crate) fn sh_command(script: &str, args: &[String]) -> String` — 把脚本中的 `\n` 换成空格，返回 `sh -c '<script>' sh <args 空格连接>`；脚本含 `'` 或 `!` 时 `panic!`（脚本是编译期常量，属于程序错误）。`args` 由调用方预先编码（路径用 `octal_arg`，数字直接 `to_string()`）。
  - `pub(crate) fn normalize_delete_target(path: &str) -> Result<String, AppError>` — 先 `validate_sftp_remote_path`，再去掉末尾所有 `/`；结果为空或为 `/` 时返回 `AppError::Ssh("拒绝删除根目录 /".into())`。

- [ ] **Step 1: 写失败测试**

```rust
#[test]
fn octal_arg_encodes_every_byte() {
    assert_eq!(octal_arg("/a"), r"'\057\141'");
    assert_eq!(octal_arg("x'%\n"), r"'\170\047\045\012'");
}
#[test]
fn sh_command_is_single_line() {
    let cmd = sh_command("a=1;\nb=2;\n", &[octal_arg("/x"), "5".into()]);
    assert!(!cmd.contains('\n'));
    assert_eq!(cmd, r"sh -c 'a=1; b=2; ' sh '\057\170' 5");
}
#[test]
#[should_panic]
fn sh_command_rejects_single_quote_in_script() { sh_command("echo 'x';", &[]); }
#[test]
fn delete_target_strips_trailing_slash_and_rejects_root() {
    assert_eq!(normalize_delete_target("/a/link/").unwrap(), "/a/link");
    assert!(normalize_delete_target("/").is_err());
    assert!(normalize_delete_target("//").is_err());
    assert!(normalize_delete_target("/a/../b").is_err());
}
#[cfg(unix)]
#[test]
fn octal_arg_roundtrip_through_real_sh() {
    // 路径含单引号、%、反斜杠、换行、尾部换行、中文、非 UTF-8 无法用 &str 表示，跳过。
    for raw in ["/t/it's", "/t/100%", "/t/a\\b", "/t/多\n行", "/t/tail\n\n", "/t/ sp "] {
        let script = format!("{}printf %s \"$p\";", decode_arg("p", 1));
        let out = std::process::Command::new("sh")
            .arg("-c").arg(script.replace('\n', " ")).arg("sh")
            .arg(octal_arg(raw).trim_matches('\'')) // 直接传参时不经过外层 shell，去掉外引号
            .output().unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), raw);
    }
}
```

- [ ] **Step 2: 运行确认失败**：`cargo test --locked shell_script` → 编译失败（模块不存在）。
- [ ] **Step 3: 实现上述四个函数**。
- [ ] **Step 4: 运行确认通过**：`cargo test --locked shell_script` → PASS。
- [ ] **Step 5: 检查点**：`cargo clippy --locked --all-targets` 无新增 error。

---

### Task 2: 常驻 shell 协议与初始化脚本（纯逻辑 + 真实 sh）

**Files:**
- Create: `src-tauri/src/ssh/shell_fs/protocol.rs`、`src-tauri/src/ssh/shell_fs/init.sh`
- Create: `src-tauri/src/ssh/shell_fs/mod.rs`（本任务只声明 `mod protocol;` 与 `pub(crate) use` 类型）
- Modify: `src-tauri/src/ssh/mod.rs`（`pub(crate) mod shell_fs;`）

**Interfaces:**
- Produces（`protocol.rs`，`pub(crate)`）：
  - 标记常量 `BEGIN_MARK = "__MARCEL_FS_BEGIN__"`、`END_MARK = "__MARCEL_FS_END__"`、`READY_MARK = "__MARCEL_FS_READY__"`。
  - `struct ShellEntry { name: String, is_dir: bool, is_file: bool, is_symlink: bool, size: u64, mode: u32, mtime: u64 }` — `mode` 含 `S_IFMT` 类型位（按 lstat 类型）；`is_dir` / `is_file` 跟随链接。
  - `struct ShellStat { is_dir: bool, is_file: bool, is_symlink: bool, size: u64, mode: u32, mtime: u64 }` — 跟随链接（与 SFTP `metadata` 一致），`is_symlink` 来自 `[ -L ]`。
  - `enum FsErrorKind { Missing, NotDir, Denied, Exists, MissingParent, CrossDevice, IsDir, Failed(String) }`
  - `struct Dialect { lister: Lister, stat: StatFlavor }`，`enum Lister { GnuFind, Posix }`，`enum StatFlavor { Gnu, Bsd, None }`
  - `fn request_line(op: &str, args: &[&str], id: u64) -> String` — `marcel_<op> <shell_escape 后的参数…> <id>\n`。
  - `fn take_reply(buf: &[u8], id: u64) -> Option<&[u8]>`（沿用 `path_shell` 实现，换标记）。
  - `fn parse_ready(buf: &[u8]) -> Option<Dialect>` — 识别 `__MARCEL_FS_READY__:42:<find|posix>:<gnu|bsd|none>\0`。
  - `fn parse_list(reply: &[u8]) -> Result<Vec<ShellEntry>, FsErrorKind>`、`fn parse_stat(reply: &[u8]) -> Result<ShellStat, FsErrorKind>`、`fn parse_unit(reply: &[u8]) -> Result<(), FsErrorKind>`（`OK` / `E:…`）、`fn parse_text(reply: &[u8]) -> Result<String, FsErrorKind>`（home）。
- 记录格式（`init.sh` 与解析器的契约）：
  - `ls`：每条目 6 个 NUL 分隔字段：`ltype`（lstat 类型：`d f l p s c b`，POSIX 回退里无法细分时为 `o`）、`ftype`（跟随后的类型：`d f`，悬空链接 `N`，其他 `o`）、`size`、`perm`（八进制权限位，不含类型）、`mtime`（整数或带小数，解析时截成整秒）、`name`。
  - `stat`：5 个字段：`ftype`、`link`（`1`/`0`）、`size`、`perm`、`mtime`。
  - 错误：单条 `E:missing|notdir|denied|exists|missing-parent|xdev|isdir`，其余 `E:<文本>` → `Failed(文本)`。
  - 类型位映射：`d→0o040000, f→0o100000, l→0o120000, p→0o010000, s→0o140000, c→0o020000, b→0o060000, o→0`；`ShellEntry.mode = 类型位(ltype) | perm`，`ShellStat.mode = 类型位(ftype) | perm`。
- `init.sh` 定义的函数（参数为 `$1`…，最后一个参数是请求 id），行为按 spec「操作」表与「语义对齐」：
  - 开头：`export LC_ALL=C`、`exec 2>/dev/null`；探测 `find / -maxdepth 0 -printf ''` 定 lister，`stat -c '%s %a %Y' /` → gnu、`stat -f '%z %Lp %m' /` → bsd、都失败 → none；末尾输出 `READY:$((40+2)):<lister>:<stat>`。
  - `marcel_ls`：GnuFind 用 `find "$d" -mindepth 1 -maxdepth 1 -printf '%y\0%Y\0%s\0%m\0%T@\0%f\0'`；Posix 用 shell 循环（`[ -L ] [ -d ] [ -f ]` 内建判定类型）+ 每 256 个条目一次批量 `stat`（gnu：`stat -c '%s %a %Y' -- …`；bsd：`stat -f '%z %Lp %m' -- …`，均为 lstat），按行与条目顺序配对；某批行数与条目数不一致时该批退回逐个 `stat`。
  - `marcel_stat`：`[ -e ] || [ -L ]` 否则 `E:missing`；数字用 `stat -L`。
  - `marcel_mkdir`、`marcel_mkdirp`、`marcel_rename`（`-e/-L` 预检 → `E:exists`；比较源与目标父目录设备号 `stat -c %d`/`stat -f %d`，不同 → `E:xdev`；`err=$(mv -- "$1" "$2" 2>&1)`）、`marcel_rm`（第二参数 `file` → `rm -f --`，`dir` → `rmdir --`）、`marcel_home`（`(cd && pwd -P) || printf '%s' "$HOME"`）。

- [ ] **Step 1: 写纯逻辑失败测试**（`protocol.rs` 内 `#[cfg(test)]`）

```rust
#[test] fn parses_gnu_find_records() {
    let reply = b"d\0d\x004096\x00755\x001700000000.5\0sub\0l\0d\x007\x00777\x001700000001\0link\0l\0N\x003\x00777\x001\0dead\0";
    let v = parse_list(reply).unwrap();
    assert_eq!((v[0].is_dir, v[0].is_symlink, v[0].mode, v[0].mtime), (true, false, 0o040755, 1700000000));
    assert_eq!((v[1].is_dir, v[1].is_symlink, v[1].mode), (true, true, 0o120777));
    assert_eq!((v[2].is_dir, v[2].is_file, v[2].is_symlink), (false, false, true));
}
#[test] fn maps_error_codes() {
    assert_eq!(parse_unit(b"E:xdev\0"), Err(FsErrorKind::CrossDevice));
    assert_eq!(parse_unit(b"E:mv: busy\0"), Err(FsErrorKind::Failed("mv: busy".into())));
}
#[test] fn parses_ready_line() {
    assert_eq!(parse_ready(b"motd junk__MARCEL_FS_READY__:42:posix:bsd\0").unwrap().lister, Lister::Posix);
    assert!(parse_ready(b"__MARCEL_FS_READY__:$((40+2)):find:gnu\0").is_none());
}
#[test] fn request_line_escapes_and_keeps_newlines() {
    assert_eq!(request_line("ls", &["/a\nb"], 3), "marcel_ls '/a\nb' 3\n");
}
```

- [ ] **Step 2: 写真实 sh 失败测试**（`mod.rs` 内 `#[cfg(unix)]`，形状照搬 `path_shell::tests::shell_protocol_against_real_sh`：起本机 `sh`，写入 `init.sh` 与若干请求，读到 EOF 后逐个 `take_reply` 解析）
  - `real_sh_ready_and_basic_ops`：READY 可解析；`mkdir` 成功后再 `mkdir` → `Exists`；`mkdir /no/such/x` → `MissingParent`；`rename` 到已存在目标 → `Exists`；`rm file`、`rm dir`（空目录）成功；`home` 非空。
  - `ls_reports_symlinks_and_dangling_links`：目录里放 `sub/`、`link -> sub`、`dead -> nowhere`、`f`（0640），断言 Review Focus 1 的三组布尔值与 `f.mode == 0o100640`。
  - `real_sh_handles_hostile_names`：创建 `it's`、`多\n行`、`100%`、`a\\b`，`ls` 名字逐个相等；`stat` 每个都成功。
  - `posix_lister_handles_large_directory`：在请求前执行 `marcel_lister=posix` 强制回退（`init.sh` 须支持这个覆盖变量：探测结果若与 `$marcel_lister` 不同则以变量为准，仅用于测试）
，目录放 3000 个文件，`ls` 返回 3000 条且耗时 < 15s；与 GnuFind（若本机支持）结果按名字排序后 `size/mode` 一致。
- [ ] **Step 3: 运行确认失败**：`cargo test --locked shell_fs` → FAIL。
- [ ] **Step 4: 实现 `protocol.rs` 与 `init.sh`**。
- [ ] **Step 5: 运行确认通过**：`cargo test --locked shell_fs` → PASS（Windows 上只跑纯逻辑部分）。
- [ ] **Step 6: 检查点**：clippy 无新增 error。

---

### Task 3: 独占通道抽象 + 下载

**Files:**
- Create: `src-tauri/src/ssh/shell_transfer/mod.rs`、`src-tauri/src/ssh/shell_transfer/channel.rs`
- Modify: `src-tauri/src/ssh/mod.rs`（`pub(crate) mod shell_transfer;`）

**Interfaces:**
- Produces（`channel.rs`）：
  - `enum ExecEvent { Stdout(Vec<u8>), Stderr(Vec<u8>), Exit(u32), Eof, Closed, Rejected }`
  - `#[async_trait] trait ExecChannel: Send { async fn send(&mut self, data: &[u8]) -> Result<(), String>; async fn send_eof(&mut self) -> Result<(), String>; async fn recv(&mut self) -> Option<ExecEvent>; async fn close(&mut self); }` — `recv` 返回 `None` 等价于 `Closed`。
  - `struct RusshExec(Channel<client::Msg>)` 实现上面 trait（`ChannelMsg::Data/ExtendedData/ExitStatus/Eof/Close/Failure` 一一映射，其余忽略）。
  - `async fn open_exec(ssh: &SshManager, session_id: &str, command: &str) -> Result<Box<dyn ExecChannel>, AppError>`（开通道失败报「打开文件通道失败：{e}（服务器可能限制了会话通道数量）」；Task 4 的常驻 shell 启动复用同一文案）。
  - `#[cfg(test)] struct FakeExec`：预置事件脚本 + 记录收到的 `send` 字节与是否 `send_eof`。
- Produces（`mod.rs`）：
  - `const STALL_TIMEOUT: Duration = 120s`、`pub(crate) const LONG_TASK_TIMEOUT: Duration = 1800s`
  - `async fn download(ssh, session_id, remote_path: &str, total: u64, sink: &mut (dyn AsyncWrite + Unpin + Send), cancel: &mut watch::Receiver<bool>, on_progress: &mut (dyn FnMut(u64) + Send)) -> Result<u64, AppError>` — 命令 `sh_command("<decode_arg p 1>exec cat -- \"$p\";", [octal_arg(remote_path)])`。
  - `async fn download_over(ch: &mut dyn ExecChannel, …同上去掉 ssh/session/path…) -> Result<u64, AppError>` — 核心循环，供假通道测试。
- 下载成功判据：字节数 == `total` **且** `Exit(0)`。`written > total` 立即报「文件在传输中被修改」；`< total` 报「下载不完整：预期 {total} 字节，实际写入 {written} 字节」；未收到 Exit 就 `Closed` 报「下载中断：连接在传输完成前关闭」；非 0 退出带 stderr。取消：`send_eof` + `close`，返回「下载已取消」。120s 无 `Stdout` 报「下载停滞超过 120 秒」。

- [ ] **Step 1: 写 `channel.rs`（trait、`RusshExec`、`FakeExec`）**，`cargo build` 通过。
- [ ] **Step 2: 写失败测试**（假通道）
  - `download_succeeds_on_exact_bytes_and_exit_zero`、`download_fails_without_exit_status`、`download_fails_on_growth`、`download_fails_on_short_read`、`download_cancel_closes_channel`、`download_reports_stderr_on_nonzero_exit`、`download_stalls_after_120s`（`tokio::time::pause`）。
- [ ] **Step 3: 运行确认失败**：`cargo test --locked shell_transfer` → FAIL。
- [ ] **Step 4: 实现 `download_over` / `download`**。
- [ ] **Step 5: 运行确认通过**：`cargo test --locked shell_transfer` → PASS。
- [ ] **Step 6: 检查点**：clippy。

---

### Task 4: 常驻 shell 运行时 + `@` 补全迁移

**Files:**
- Modify: `src-tauri/src/ssh/shell_fs/mod.rs`
- Modify: `src-tauri/src/ssh/session.rs:63-64`（`path_shell` 槽位 → `shell_fs: SharedSlot<shell_fs::ShellFs>`）
- Modify: `src-tauri/src/ssh/manager.rs`（四处 `path_shell: SharedSlot::new()` → `shell_fs: SharedSlot::new()`）
- Modify: `src-tauri/src/commands/path_complete.rs`
- Delete: `src-tauri/src/ssh/path_shell.rs`（及 `ssh/mod.rs` 中声明）

**Interfaces:**
- Consumes: Task 2 的 `protocol` 全部类型与函数；Task 3 的 `ExecChannel` / `RusshExec` / `FakeExec` / `open_exec`；`sftp_shared::{SharedSlot, Reap, IDLE_EVICTION}`。
- Produces（`shell_fs`，`pub(crate)`）：
  - `enum ShellFsError { Rejected(FsErrorKind), OutcomeUnknown(String), Unavailable(String) }`，`impl ShellFsError { fn into_app(self, action: &str, path: &str) -> AppError }` — 文案形如「{action}失败：{path}：目录不存在 / 没有权限 / 目标已存在 / 结果未知，请刷新确认 / …」。
  - `async fn list(ssh: &SshManager, session_id: &str, dir: &str) -> Result<Vec<ShellEntry>, ShellFsError>`
  - `async fn stat(ssh, session_id, path) -> Result<ShellStat, ShellFsError>`
  - `async fn mkdir(ssh, session_id, path) -> Result<(), ShellFsError>`、`mkdir_p(...)`
  - `async fn rename(ssh, session_id, old: &str, new: &str) -> Result<(), ShellFsError>`
  - `enum ShortRemove { File, EmptyDir }`，`async fn remove_short(ssh, session_id, path, kind: ShortRemove) -> Result<(), ShellFsError>` — 内部先 `normalize_delete_target`。
  - `async fn home(ssh, session_id) -> Result<String, ShellFsError>`
  - `SshManager` 类型路径：`crate::ssh::connection::SshManager`。
- 启动（`ShellFs::start`）：开通道 → `exec(true, "sh")` → 写 `init.sh` → 10s 内等 READY。失败分类（`Unavailable`）：
  - 开通道失败：「打开文件通道失败：{e}（服务器可能限制了会话通道数量）」
  - 收到 `ChannelMsg::Failure`：「当前服务器禁止命令通道（exec），文件功能不可用」
  - READY 前 `Eof`/`Close`/ExitStatus：「远端没有执行文件管理 shell（可能被 ForceCommand / 堡垒机替换，或缺少 sh）：{已收到输出前 200 字节}」
  - 超时：「当前服务器的命令通道没有响应（可能被替换为 internal-sftp 或堡垒机菜单）」
  - READY 中 `stat=none`：`list` / `stat` 返回 `Unavailable("远端缺少 stat / find，无法列目录")`，其余操作照常。
- 重试规则（spec「失效与重试」）：只读操作（list / stat / home）在 `ChannelGone` 或超时时作废通道并重建重试一次；写操作（mkdir / mkdir_p / rename / remove_short）发出后失败 → `OutcomeUnknown`，写入前就失败（`data()` 报错）→ 重建重试一次。超时 15s。
- 为可测，把「在一个通道上发请求、读回复」写成基于 Task 3 `ExecChannel` trait 的函数 `async fn roundtrip(ch: &mut dyn ExecChannel, line: &str, id: u64, timeout: Duration) -> Result<Vec<u8>, RoundtripError>`，用 `FakeExec` 测试。

- [ ] **Step 1: 写失败测试**（假通道，Windows 可跑；`tokio::time::pause()` 控制时间）
  - `start_classifies_rejected_exec`：假通道对 exec 回 `Rejected` → 错误含「禁止命令通道」。
  - `start_classifies_replaced_command`：假通道输出 `"Welcome to JumpServer\r\n"` 后 `Closed` → 错误含「可能被 ForceCommand / 堡垒机替换」与「Welcome」。
  - `start_times_out_without_ready`：无任何输出 → 10s 后报「没有响应」，测试总耗时（虚拟时间）≤ 11s。
  - `readonly_request_retries_once_after_channel_gone`、`write_request_after_send_reports_unknown`：第一次请求后通道 `Closed`，`list` 第二次在新通道成功；`mkdir` 返回 `OutcomeUnknown`。
- [ ] **Step 2: 运行确认失败**：`cargo test --locked shell_fs::` → FAIL。
- [ ] **Step 3: 实现** `ShellFs`（`Mutex<Option<Box<dyn ExecChannel>>>` + `AtomicU64` id + `Dialect`）、`SharedSlot` 槽位接入、`spawn_reaper`（照搬 `path_shell::spawn_reaper`）、以上公开函数。
- [ ] **Step 4: 迁移 `path_complete.rs`**：改调 `shell_fs::list`，把 `ShellEntry` 映射为原 `RemotePathEntry { name, is_dir }`（`RemotePathEntry` 移到 `path_complete.rs` 定义，序列化结构不变）。删除 `path_shell.rs`，将其中 `takes_only_the_reply_for_the_requested_id` / `incomplete_reply_is_not_taken` 两个用例改写进 `protocol.rs` 测试。
- [ ] **Step 5: 运行确认通过**：`cargo test --locked shell_fs path_complete` → PASS。
- [ ] **Step 6: 检查点**：`cargo test --locked`、clippy。

---

### Task 5: 上传 wrapper + 上传 API（含未知大小两阶段）

**Files:**
- Create: `src-tauri/src/ssh/shell_transfer/upload.sh`、`src-tauri/src/ssh/shell_transfer/commit.sh`
- Modify: `src-tauri/src/ssh/shell_transfer/mod.rs`

**Interfaces:**
- Consumes: Task 1 `sh_command` / `octal_arg`，Task 3 `ExecChannel` / `download`，Task 4 `shell_fs::stat`。
- Produces：
  - `enum UploadSize { Known(u64), Unknown }`
  - `async fn upload(ssh, session_id, remote_path: &str, source: &mut (dyn AsyncRead + Unpin + Send), size: UploadSize, replace: bool, cancel: &mut watch::Receiver<bool>, on_progress: &mut (dyn FnMut(u64) + Send)) -> Result<u64, AppError>`
  - `async fn upload_over(ch: &mut dyn ExecChannel, source, size: u64, cancel, on_progress) -> Result<u64, AppError>`（Known 路径核心，供假通道测试）
  - `async fn write_all(ssh, session_id, remote_path, bytes: &[u8], replace: bool) -> Result<(), AppError>`（编辑器 / Agent / sysopen 的整块写）
  - `async fn read_all(ssh, session_id, path: &str, max: u64) -> Result<(Vec<u8>, ShellStat), ReadAllError>` — `shell_fs::stat` → 目录报「无法读取目录」→ `size > max` 返回 `TooLarge(size)` → `download` 到 `Vec`。
  - `enum ReadAllError { IsDir, TooLarge(u64), Other(AppError) }` — 让编辑器（2MB）与 Agent（`read_size_limit_error`）各自生成原有文案。
- `upload.sh`：内容即 spec「上传」节的 wrapper（`$1` 编码路径、`$2` 大小、`$3` replace），逐句以 `;` 结尾以便 `sh_command` 压成单行；单引号一律改用双引号写 trap：`trap "rm -f \"\$sidecar\"" EXIT`。
- `commit.sh`：两阶段的提交步骤（`$1` 编码目标路径、`$2` 编码 sidecar 路径、`$3` replace）：复用 wrapper 中「存在检查 → 链接解析 → ISDIR → mode → chmod → mv」部分，不含数据接收。两份脚本共享的片段用 Rust 常量拼接，不复制粘贴。
- 退出码 → 文案（与现有一致）：`3` 「远程文件已存在，请先删除或重命名再上传」；`7` 「目标路径已存在同名目录」；`4` 「打开远程文件失败：{stderr}；请检查目标目录写权限和磁盘空间」；`5` 「上传不完整：预期 {size} 字节，实际上传 {got} 字节」；`6` 「提交远程文件失败: {stderr}」；无 Exit 就 `Closed` 「提交结果未知，请刷新确认」；取消「上传已取消」。
- 取消：`send_eof` 后最多等 5s 的 `Exit`（wrapper 走短数据分支清理 sidecar），再 `close`。本地读到的字节已超 `Known(size)` 时报「上传后大小与预期不一致：预期 {total} 字节，实际 {written} 字节，可能有程序正在更改此文件」（沿用现文案）。
- Unknown：数据通道 `sh_command("<decode p 1>umask 077; cat > \"$p\";", [octal_arg(sidecar)])`（sidecar 用 `remote_sidecar_path(remote_path, "upload")`）→ 本地 EOF 后 `send_eof`，要求 `Exit(0)` → 开提交通道跑 `commit.sh`；取消或本地读失败时尽力开通道 `rm -f` sidecar。

- [ ] **Step 1: 写真实 sh 失败测试**（`#[cfg(unix)]`，直接 `Command::new("sh").arg("-c").arg(<压成单行的脚本>)` 驱动，stdin 灌数据）
  - `wrapper_uploads_new_file_with_default_mode`：新文件内容一致，权限 = `0666 & !umask`。
  - `wrapper_short_input_keeps_target_and_removes_sidecar`：目标原内容 `old`、声明 10 字节只给 3 字节 → 退出码 5，目标仍为 `old`，目录内无 `.marcel-upload-` 文件。
  - `wrapper_refuses_existing_without_replace`（码 3，目标不变）、`wrapper_refuses_directory_target`（码 7，目录内无新文件）。
  - `wrapper_preserves_mode_and_writes_through_symlink`：目标 0600 经链接 `l -> real`，replace=1 后 `real` 内容更新、仍 0600、`l` 仍是链接。
  - `wrapper_uploads_to_hostile_path`：目标名 `多\n行 it's`。
  - `scripts_are_single_line_safe`（无需 unix）：`upload.sh`、`commit.sh`、`init.sh` 都不含 `'` 与 `!`。
- [ ] **Step 2: 写假通道失败测试**：`read_all_reports_too_large_before_download`（stat 结果超限时不打开下载通道）、`upload_maps_exit_codes`（3/4/5/6/7 各一）、`upload_unknown_when_closed_without_exit`、`upload_cancel_sends_eof_and_waits_for_exit`、`upload_detects_local_growth`。
- [ ] **Step 3: 运行确认失败**：`cargo test --locked shell_transfer::` → FAIL。
- [ ] **Step 4: 实现** 两份脚本与 `upload` / `upload_over` / `write_all` / `read_all` / Unknown 两阶段。
- [ ] **Step 5: 运行确认通过**：`cargo test --locked shell_transfer` → PASS。
- [ ] **Step 6: 检查点**：clippy。

---

### Task 6: 长任务通道（递归删除）

**Files:**
- Modify: `src-tauri/src/ssh/shell_transfer/mod.rs`
- Modify: `src-tauri/src/commands/sftp.rs:34`（`REMOTE_TASK_TIMEOUT` 改为 `= crate::ssh::shell_transfer::LONG_TASK_TIMEOUT`）

**Interfaces:**
- Produces：
  - `struct LongOutput { exit: u32, stdout: String, stderr: String }`
  - `async fn run_long(ssh, session_id, script: &str, args: &[String], timeout: Duration, cancel: Option<&mut watch::Receiver<bool>>) -> Result<LongOutput, LongError>`
  - `enum LongError { TimedOut, Cancelled, Lost, Other(AppError) }` — 调用方据此生成「本机已停止等待，远端可能仍在继续」类文案。
  - `async fn remove_recursive(ssh, session_id, path: &str, timeout: Duration) -> Result<(), AppError>` — 先 `normalize_delete_target`；脚本 `rm -rf -- "$p"`；超时文案：「删除等待超时（{分钟} 分钟）：本机已停止等待，远端删除可能仍在继续，请稍后刷新确认」；非 0 退出带 stderr。

- [ ] **Step 1: 写失败测试**（假通道）：`run_long_collects_output_and_exit`、`run_long_timeout_closes_channel`、`remove_recursive_rejects_root_before_opening_channel`（假 `ssh` 不可用也应先返回根目录错误）、`remove_recursive_strips_trailing_slash`（断言发出的命令里编码后的路径不以 `\057` 结尾）。
- [ ] **Step 2: 运行确认失败** → FAIL。
- [ ] **Step 3: 实现**。
- [ ] **Step 4: 运行确认通过** → PASS。
- [ ] **Step 5: 检查点**：clippy。

---

### Task 7: GUI 元数据命令迁移（list / mkdir / rename / remove / home / mtime / paste）

**Files:**
- Modify: `src-tauri/src/commands/sftp.rs:59-213, 604-640`
- Modify: `src-tauri/src/commands/sftp_paste.rs:108-140`

**Interfaces:**
- Consumes: Task 4 `shell_fs::*`，Task 6 `remove_recursive`、`LONG_TASK_TIMEOUT`。
- 映射（命令签名与返回不变）：
  - `sftp_list_dir` → `shell_fs::list`；`FileEntry { name, is_dir, is_file, is_symlink, size, mode }` 逐字段取 `ShellEntry`。
  - `sftp_mkdir` → `shell_fs::mkdir`（错误前缀「创建目录失败」）。
  - `sftp_rename` → `shell_fs::rename`（「重命名失败」）。
  - `sftp_remove`：`!is_dir` → `remove_short(File)`；`is_dir` → `shell_fs::stat`，`is_symlink` 时降级 `remove_short(File)`（删链接本身），否则 `remove_recursive(…, LONG_TASK_TIMEOUT)`。删除 `sftp_remove_recursive`。
  - `sftp_remove_via_shell`：不变。
  - `sftp_home_dir` → `shell_fs::home`；`sftp_get_mtime` → `shell_fs::stat`（`is_dir` 时报「路径是目录，不是文件」）。
  - `sftp_paste::paste_entry`：已有名字集合改用 `shell_fs::list`；剪切先 `shell_fs::rename`：`Rejected(CrossDevice)` → 落入现有 `build_move_cmd` 的 `command_exec` 分支（已是长任务路径）；`OutcomeUnknown` → 返回错误不再 mv；其他 `Rejected` → 返回错误。
- 更新 `commands/sftp.rs:55-57` 的模块注释（不再是共享 SFTP）。

- [ ] **Step 1: 写失败测试**：`sftp_paste` 中把「rename 结果 → 下一步」抽成纯函数 `fn after_rename(result: Result<(), ShellFsError>) -> PasteNext`（`Done` / `FallbackMove` / `Fail(AppError)`），测 `CrossDevice → FallbackMove`、`OutcomeUnknown → Fail`、`Ok → Done`。
- [ ] **Step 2: 运行确认失败** → FAIL。
- [ ] **Step 3: 实现以上迁移**；删除这些函数里所有 `with_shared_sftp` / `open_sftp` 调用。
- [ ] **Step 4: 运行确认通过**：`cargo test --locked commands::` → PASS；`grep -n "with_shared_sftp\|open_sftp" src-tauri/src/commands/sftp_paste.rs` 无结果。
- [ ] **Step 5: 检查点**：`cargo test --locked`、clippy。

---

### Task 8: GUI 正文命令迁移（读 / 写 / 下载 / 上传 / 预览 / sysopen）

**Files:**
- Modify: `src-tauri/src/commands/sftp.rs:549-1170, 1282-1608, 1798-1950`
- Modify: `src-tauri/src/commands/sftp_sysopen.rs:225-300, 405-440, 840-880`
- Modify: `src-tauri/src/agent/tools/sftp_transfer.rs:1110-1130, 1440-1545`（**仅为编译**：两处调用改成新签名，见「编译耦合」）

**Interfaces:**
- **编译耦合**：`stream_upload_single_file` / `stream_download_single_file` 签名变了，`agent/tools/sftp_transfer.rs` 的两处调用必须在本任务一并改成新签名（上传传 `ssh, session_id`；下载先 `shell_fs::stat` 取 `total`、删掉 `open_sftp_raw` 与裸句柄），否则整个 crate 编译不过。本任务不碰 Agent 的其余部分（`SftpBackend`、`sftp_probe`、`resolve_upload_remote_path`），留给 Task 10。
- Consumes: Task 3 `download`，Task 5 `read_all` / `ReadAllError`、 `upload` / `write_all` / `UploadSize`。
- Produces（供 Task 9、10 使用，**签名变更**）：
  - `pub(crate) async fn stream_remote_to_local_file(app: &AppHandle, ssh: &SshManager, session_id: &str, remote_path: &str, local: &mut tokio::fs::File, cancel_rx: &mut watch::Receiver<bool>, download_id: &str, total: u64) -> Result<u64, AppError>` — 包 `shell_transfer::download`，进度经现有 `ProgressThrottle` 发 `sftp-download-progress`。
  - `pub(crate) async fn stream_download_single_file(app: &AppHandle, ssh: &SshManager, session_id: &str, remote_path: &str, total: u64, local_path: &str, download_id: &str, cancel_rx: &mut watch::Receiver<bool>, allow_replace: bool) -> Result<(), AppError>` — 本地 `.part` / 备份恢复逻辑原样保留。
  - `pub(crate) async fn stream_upload_single_file(app: &AppHandle, ssh: &SshManager, session_id: &str, local_file: &mut tokio::fs::File, total: u64, size_known: bool, remote_path: &str, upload_id: &str, cancel_rx: &mut watch::Receiver<bool>, allow_replace: bool) -> Result<(), AppError>` — `size_known=false` 用 `UploadSize::Unknown`；成功后发 `sftp-upload-done`。
- 映射：
  - `sftp_read_file` → `read_all(…, MAX_EDITOR_FILE_SIZE)`，`IsDir` 报「无法编辑目录」，`TooLarge` 用原文案「文件过大 ({} MB)，编辑器限制为 2 MB」，`mtime` 取 `ShellStat.mtime`。
  - `sftp_write_file` → `write_all(…, replace=true)`。
  - `sftp_download_stream` → `shell_fs::stat`（非普通文件「只能下载普通文件」）+ 上面两个函数；content URI 分支改用新的 `stream_remote_to_local_file`。
  - `sftp_upload_stream` → `stream_upload_single_file(…, allow_replace=false)`。
  - `sftp_preview_image` → `shell_fs::stat` + `download` 到临时文件（上限检查保持 50MB）。
  - `sftp_sysopen`：下载阶段 `download`、回传阶段 `upload(…, Known(total), replace=true)`；`metadata` 改 `shell_fs::stat`。
- 删除：`DOWNLOAD_PREFETCH_CONCURRENCY`、`PrefetchedChunk`；`remote_sidecar_path` 保留。
- **不要在本任务删除** `commit_remote_temp_file` / `resolve_commit_target` / `restore_remote_permissions` / `upload_open_error`：`agent/tools/file_ops.rs` 仍在调用，删了整个 crate 编译不过。它们随 Task 10 一起删。

- `MAX_PREVIEW_IMAGE_BYTES` 与 `SYSOPEN_MAX_BYTES` 不变。

- [ ] **Step 1: 调整现有测试**：`commands/sftp.rs` 中依赖 `russh_sftp` 假会话的测试改为针对 `ProgressThrottle` / 本地落盘逻辑的纯测试；删除只测已删函数的用例（在检查点里列出删掉的用例名）。
- [ ] **Step 2: 实现迁移**。
- [ ] **Step 3: 运行**：`cargo test --locked commands::` → PASS；`grep -n "open_sftp\|with_shared_sftp\|russh_sftp" src-tauri/src/commands/sftp.rs src-tauri/src/commands/sftp_sysopen.rs` 无结果。
- [ ] **Step 4: 检查点**：`cargo test --locked`、clippy、`pnpm exec tsc --noEmit`（确认前端契约未动）。

---

### Task 9: 文件夹上传迁移

**Files:**
- Modify: `src-tauri/src/commands/sftp_folder_upload.rs:250-480`

**Interfaces:**
- Consumes: Task 4 `shell_fs::{list, stat}`，Task 5 `upload`，Task 1 `sh_command`。
- 映射：flat 模式的远端顶层名字改 `shell_fs::list`（`collect_remote_top_level_names` 改签名为 `(ssh: &SshManager, session_id: &str, dir: &str) -> Result<Vec<String>, AppError>`）；非 flat 的「已存在」检查改 `shell_fs::stat` 成功即存在；zip 上传改 `shell_transfer::upload(…, "/tmp/marcel-upload-<uuid>.zip", Known(total), replace=false)`，进度回调里沿用现有「进度 + 阶段状态」两条事件；结束清理临时包改 `shell_fs::remove_short(File)`。unzip 检查 / 解压命令不变。

- [ ] **Step 1: 确认现有纯测试**（`find_name_collisions`、`folder_upload_percent`）仍通过。
- [ ] **Step 2: 实现迁移**。
- [ ] **Step 3: 运行**：`cargo test --locked sftp_folder_upload` → PASS；文件中无 `open_sftp`。
- [ ] **Step 4: 检查点**：clippy。

---

### Task 10: Agent 迁移（ShellBackend / 探测 / 传输）

**Files:**
- Modify: `src-tauri/src/agent/tools/file_ops.rs:1-260`（`SftpBackend` → `ShellBackend`，所有 `SftpBackend::new` 调用点）
- Modify: `src-tauri/src/agent/tools/sftp_probe.rs`
- Modify: `src-tauri/src/agent/tools/sftp_transfer.rs:1040-1130, 1365-1540`（含 `resolve_upload_remote_path`）
- Modify: `src-tauri/src/commands/sftp.rs`（删除 `commit_remote_temp_file` / `resolve_commit_target` / `restore_remote_permissions` / `upload_open_error` 四个只服务 SFTP 的辅助函数）

**Interfaces:**
- Consumes: Task 3、4、5、8 的函数。
- `ShellBackend<'a> { ssh: &'a SshManager, session_id: &'a str }` 实现 `FileBackend`：
  - `read` → `read_all(…, MAX_READ_FILE_BYTES)`，`TooLarge(size)` → `read_size_limit_error(path, size)` 原文案；
  - `write` → `write_all(…, replace=true)`；
  - `list` → `shell_fs::list`，`kind`：`is_symlink → Symlink`，否则 `is_dir → Dir`，否则 `File`（与旧版「lstat 下链接不是目录」一致：链接优先）；`mode` 原样。
  - 错误前缀由 `SFTP unavailable / SFTP read failed` 改为 `remote file access unavailable / remote read failed`（面向模型的文案；在检查点里列出改动的字符串）。
- `remote_file_exists` → `shell_fs::stat(..).is_ok()`。
- `resolve_upload_remote_path` 参数由 `&SftpSession` 改为 `(ssh: &SshManager, session_id: &str)`，内部用 `shell_fs::stat`。
- 上传调用新 `stream_upload_single_file(…, allow_replace=false)`；下载先 `shell_fs::stat` 取 `total`，再调新 `stream_download_single_file`。删除 `open_sftp_raw` 调用。
- 删除 `commands/sftp.rs` 里四个 SFTP 辅助函数；`sftp_transfer.rs` 的调用签名在 Task 8 已改好，本任务只处理 `resolve_upload_remote_path` 与探测。


- [ ] **Step 1: 调整 `file_ops.rs` 测试**：引用 `SftpBackend` 的测试改名 `ShellBackend`；新增 `list_kind_prefers_symlink`（纯映射函数 `fn entry_kind(e: &ShellEntry) -> EntryKind` 的单测）。
- [ ] **Step 2: 运行确认失败** → FAIL。
- [ ] **Step 3: 实现迁移**。
- [ ] **Step 4: 运行**：`cargo test --locked agent::tools` → PASS；`grep -rn "open_sftp\|SftpBackend" src-tauri/src/agent` 无结果。
- [ ] **Step 5: 检查点**：`cargo test --locked`、clippy。

---

### Task 11: MCP `SftpExecutor` 迁移并改为流式

**Files:**
- Modify: `src-tauri/src/mcp_server/sftp_ops.rs`

**Interfaces:**
- Consumes: Task 3、4、5、6。
- 结构 `TransferResult` / `FileInfo` 与 `SftpExecutor` 公开方法签名不变；`external_executor.rs` 不改（`check_remote_path` 闸门保留）。
- `upload`：`validate_sftp_remote_path` → 父目录 `shell_fs::mkdir_p` → 本地文件流式 `shell_transfer::upload(…, Known(len), replace=true)`（不再整文件进内存）。删除 `ensure_remote_dir`。
- `download`：`shell_fs::stat` → 本地 `<path>.marcel-mcp-<uuid>.part` 流式 `download` → `rename` 到目标（失败删 `.part`）。
- `list`：`shell_fs::list`；`modified: Some(mtime)`；`permissions: Some(format!("{:o}", mode & 0o7777))`；`path` 拼接规则沿用。
- `delete`：`recursive` → `remove_recursive(…, LONG_TASK_TIMEOUT)`；否则 `stat` 后按 `is_dir && !is_symlink` 选 `remove_short(EmptyDir)` / `remove_short(File)`。删除 `remove_recursive`（SFTP 版）。

- [ ] **Step 1: 写失败测试**：把 `FileInfo` 构造抽成 `fn file_info(dir: &str, e: &ShellEntry) -> FileInfo`，测 `modified` 为 `Some`、`permissions == "755"`（输入 `mode = 0o040755`）、根目录下 `path == "/x"`。
- [ ] **Step 2: 运行确认失败** → FAIL。
- [ ] **Step 3: 实现迁移**。
- [ ] **Step 4: 运行**：`cargo test --locked mcp_server` → PASS；`grep -n "SftpSession\|open_sftp" src-tauri/src/mcp_server/sftp_ops.rs` 无结果。
- [ ] **Step 5: 检查点**：clippy。

---

### Task 12: 收口：SFTP 入口只留给同步

**Files:**
- Modify: `src-tauri/src/ssh/manager.rs:1040-1210`
- Modify: `src-tauri/src/sync/storage/sftp.rs`（及新增 `src-tauri/src/sync/storage/sftp_access.rs` 或放在同文件内）
- Modify: `src-tauri/src/ssh/sftp_shared.rs:1-35`（模块文档改为「同步专用」）
- Modify: `docs/superpowers/specs/2026-12-01-shell-file-backend-design.md`（把「`pub(in crate::sync)`」改成本任务的 token 方案）

**Interfaces:**
- 删除 `SshManager::open_sftp_raw` 与 `open_sftp_raw_on`。
- 编译期闸门：`pub(in crate::sync)` 对定义在 `crate::ssh` 里的方法不合法（可见性路径必须是祖先模块），改用**令牌类型**：
  - 在 `crate::sync::storage` 定义 `pub struct SyncSftpAccess(());`，构造函数 `pub(in crate::sync) fn new() -> Self`。
  - `SshManager::open_sftp(&self, _: &SyncSftpAccess, session_id: &str)`、`with_shared_sftp(&self, _: &SyncSftpAccess, session_id, op)` 增加该参数。同步模块之外拿不到令牌，任何新写的 SFTP 调用都会编译失败。
  - `sync/storage/sftp.rs` 的两处调用（`:420`、`:549`）与 `sync/storage/sftp/tests.rs` 传入令牌。
- `SshConnection.sftp_meta` 槽位保留（同步在用）。

- [ ] **Step 1: 实现**令牌与签名变更、删除 `open_sftp_raw`。
- [ ] **Step 2: 运行**：`cargo build --locked` 通过；`grep -rn "open_sftp\|with_shared_sftp" src-tauri/src --include=*.rs | grep -v "^src-tauri/src/sync/\|^src-tauri/src/ssh/manager.rs"` 只剩注释或无结果。
- [ ] **Step 3: 更新** `sftp_shared.rs` 模块文档、`commands/sftp.rs` 与 `agent/transfer.rs` 中提及 SFTP 实现的注释，以及 spec 中的闸门描述。
- [ ] **Step 4: 检查点**：`cargo test --locked`、`cargo clippy --locked --all-targets`、`pnpm test`、`pnpm exec tsc --noEmit`。

---

### Task 13: 手工矩阵（发布前，需要真实服务器）

不写代码，逐项执行 spec「测试策略 → 手工矩阵」并记录结果到 `docs/superpowers/plans/2026-12-01-shell-file-backend.md` 末尾的「验证记录」。**第一项先做**：用 `probe-exec.sh`（spec 讨论中给出的探测脚本）在 JumpServer/koko 直连资产上确认 exec 可用；不可用时停下，与用户决定堡垒机场景的处理，再继续其他项。

- [ ] koko exec 探测
- [ ] SFTP 被 chroot、shell 正常的服务器：浏览到 `/`、上传 / 下载 / 编辑 / 预览
- [ ] GNU / busybox（Alpine）/ BSD 三种远端：列目录（含链接、悬空链接）、上传权限位
- [ ] 登录 shell 为 fish / tcsh 的账号：上传 / 下载 / 递归删除
- [ ] >1GB 上传下载、传输中取消、传输中断线；局域网与 100ms RTT 吞吐记录
- [ ] 覆盖 / 不覆盖、0600 / 0755 保留、符号链接写穿、目标是目录
- [ ] 跨文件系统剪切粘贴
- [ ] MCP 四工具 + Agent 读 / 写 / 列 / 上传 / 下载

## 验证记录

（Task 13 执行时填写）
