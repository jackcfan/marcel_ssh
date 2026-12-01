# 远端文件操作去 SFTP 化设计稿

日期：2026-12-01
状态：设计待评审（方案已选：分层 shell 后端）

## 意图与原因

部分服务器管理员用 sshd 的 `ChrootDirectory` / `ForceCommand internal-sftp -d …`
把 SFTP 子系统限制在固定目录里。SFTP 眼里的 `/` 是 jail 根，而终端、`ssh_execute`、
`@` 路径补全看到的是 shell 的真实根 —— 同一台机器出现两套路径语义。

于是：

- GUI 文件管理器拿着真实绝对路径（如 `/home/u/app`）去问 SFTP，jail 里不存在，列目录、
  上传、下载、编辑、预览大面积失败；
- MCP 的 `sftp_list` / `sftp_upload` / `sftp_download` / `sftp_delete` 同理不可用；
- Agent 的 `read_file` / `write_file` / `list_directory` 也走同一个 SFTP 后端。

`ssh/path_shell.rs` 已经为 `@` 补全做过一次同样的取舍：**不用 SFTP，用常驻 shell
列目录，且不拿 SFTP 当后备**。本设计把这条路线扩展到全部远端文件功能。

## 目标

- GUI 文件管理器、Agent 文件工具、MCP `sftp_*` 工具在 SFTP 被 chroot / 限制的服务器上
  恢复正常，并与终端看到同一棵目录树。
- 会话内的文件操作不再依赖 SFTP 子系统。
- 保持现有对外契约不变：Tauri 命令名、MCP 工具名、前端事件名、参数字段、返回结构。
- 保持现有行为语义：进度、取消、原子落盘、权限位保留、大小完整性校验、路径校验、
  压缩 / 解压 / 粘贴 / 快速删除。

## 非目标

- **不做 SFTP 兜底**（“shell 不通就退回 SFTP”）。只在所有目标机 exec 可用这一前提下设计；
  连 shell 都进不去的机器，文件功能明确报错，不做双后端。
- **不改同步功能的 SFTP 存储适配器**（`sync/storage/sftp.rs`）。它连的是用户自选的另一台
  同步服务器，与当前会话是否被 chroot 无关；`russh-sftp` 依赖因此保留。
- 不改前端 UI、不改命令名 / 工具名、不重命名模块（`commands/sftp*.rs` 名称保留，
  内部实现替换）。
- 不做断点续传、不做 Windows 远端（本来就不支持）、不做随机区间读写。
- 不追求与 SFTP 完全一致的吞吐；高延迟链路性能作为后续实测项。

## 约束

- 目标机提供 POSIX `sh`（登录 shell 是 fish / csh 不影响：显式 exec `sh`）。
  `cat`、`head` 基本全平台都有；`stat`、`find`、`tar`、`readlink` 存在 GNU / BSD / busybox 差异。
- 批量小文件的通道启动成本约 470ms（仓库内既有实测），需要靠归档传输摊薄。
- CI 在 Windows 上跑 Rust 测试：真实 `sh` 的集成测试只能 `#[cfg(unix)]` 门控，
  Windows 上依赖协议解析单测与伪后端测试。
- 路径一律经 `validate_sftp_remote_path` 与 `shell_escape` 处理；不允许把外部字符串
  拼进 shell 脚本。

## 备选方案

### A. 分层（采用）

元数据（列目录 / stat / mkdir / rename / 删除 / 家目录）走**每条连接一个常驻 `sh`**，
NUL 分帧、请求-响应；文件正文走**每次传输独占一条 exec 通道**的裸字节流；目录传输
复用现有的本地 zip + 远端 unzip 管线，只替换载荷传输。

优点：大传输不阻塞浏览；裸通道无分帧、取消简单（关通道）；故障隔离；吞吐可扩展。
缺点：每条载荷通道一次 shell 启动（约 470ms）；多选小文件逐个传会累积；两类通道
各有一套生命周期与清理逻辑；目录传输依赖 zip/unzip（现状已经依赖）。

### B. 全常驻多路复用

所有操作压在一条（或两条）常驻 `sh` 上，二进制也用长度前缀分帧。

优点：零重复启动、小文件延迟均匀、协议与代码路径单一、依赖最少（`sh` + `cat`）。
缺点：大传输阻塞同通道上的一切；分帧 / 背压 / 取消 / 错位恢复复杂；单通道吞吐受
SSH 窗口限制；本质是用 shell 重写一遍 SFTP；单点故障影响全部文件功能。

### 被淘汰

- **base64 文本编码**：33% 开销，只适合小文件，不能承担大传输。
- **自实现 SCP 协议**：多一套协议，还要依赖远端 `scp` 二进制，收益为零。
- **保留 SFTP + chroot 根映射**：只能访问 jail 内，Agent / MCP 的任意绝对路径依旧无解。

## 总体设计

三层，GUI / Agent / MCP 共用：

```
┌─────────────────────────────┐
│ commands/sftp*.rs  agent/tools/*  mcp_server/sftp_ops.rs │
└──────────────┬──────────────────────────────┬───────────┘
               │ 元数据 / 小操作                │ 文件正文
               ▼                              ▼
   ssh/shell_fs.rs（每条连接一个常驻 sh）   ssh/shell_transfer.rs（每传输一条 exec 通道）
   list / stat / mkdir / rename / rm / home   cat 下载；head+commit 上传
```

- **常驻 shell 只承载短小的文本元数据**，绝不混入二进制正文；这样协议保持 NUL 分帧即可，
  没有长度前缀与内容串帧问题。
- 文件正文（编辑、Agent 读写、预览、上传、下载）一律走独占通道。
- **递归删除目录也不进常驻 shell**：常驻 shell 是单请求串行的，几十万小文件的 `rm -rf`
  会把它占住数分钟，期间该连接上所有 list / stat / rename / `@` 补全全部排队。递归删除
  打开一条独立 exec 通道执行，沿用长超时与「关通道即停止等待」的取消语义。
- `ssh/path_shell.rs` 合并进 `ssh/shell_fs.rs`：`@` 补全与文件管理器共用同一条常驻 shell。
- 每条连接最多一个常驻 shell；沿用 `SharedSlot` 的创建 / 失效 / 空闲回收（180s）机制。
- 同步的 SFTP 存储继续使用 `SshManager::open_sftp` / `with_shared_sftp`；这两个方法从
  “文件功能主路径”降级为 “同步专用”。

### 模块落点

- 新增 `src-tauri/src/ssh/shell_fs.rs`：常驻 shell 的启动、协议、元数据操作、
  `@` 补全列目录。
- 新增 `src-tauri/src/ssh/shell_transfer.rs`：下载 / 上传通道的打开、读写、提交校验，
  以及递归删除用的独占长通道。
- `ssh/session.rs`：`path_shell` 槽位替换为 `shell_fs` 槽位。
- `ssh/manager.rs`：新增 `shell_fs(session_id)`、`open_download`、`open_upload`；
  移除 `open_sftp_raw`；`open_sftp` / `with_shared_sftp` 仅保留给同步。
- `ssh/path_shell.rs`：迁移完成后删除。
- `ssh/sftp_shared.rs`：`SharedSlot` 继续复用；SFTP 错误分类保留给同步。

## 常驻 shell 协议

### 启动

exec `sh`，写入初始化脚本（不依赖登录 shell）：

```
export LC_ALL=C
exec 2>/dev/null
# 定义 marcel_ls / marcel_stat / marcel_mkdir / marcel_rename / marcel_rm /
# marcel_home / marcel_mkdirp，以及探测好的 stat 参数（GNU / BSD / busybox）
```

stderr 统一丢弃，错误通过显式 `E:<reason>` 码返回；需要错误文本的操作（rename / rm）
把命令 stderr 捕进变量后作为字段回传，不直接写 stdout。

### 请求 / 响应

每次写一行：`marcel_<op> '<shell_escape 后的路径>' [附加参数] <id>\n`。

响应是 NUL 分隔记录，`BEGIN:<id>` 开头、`END:<id>` 结尾（与现有 `path_shell` 同构）。
路径不一定含换行：**含 `\n` / `\r` 的路径在本层明确拒绝**（现有 `shell_escape` 的行协议
无法承载），前端列目录仍可展示，但导航 / 操作给出清晰错误。这是已知的小退化。

### 操作

| 操作 | 响应记录 |
|---|---|
| `ls <dir>` | 每条：`d` / `f` / `l`，随后 `size`、`mode`、`mtime`、`name`（NUL 分隔） |
| `stat <path>` | `type`、`size`、`mode`、`mtime`，或 `E:missing` / `E:denied` |
| `mkdir <path>` | `OK` 或 `E:exists` / `E:denied` / `E:missing-parent` |
| `mkdirp <path>` | `OK` 或 `E:denied` |
| `rename <old> <new>` | `OK` 或 `E:exists` / `E:missing` / `E:denied` / `E:<stderr>` |
| `rm <path> <recursive>` | `OK` 或 `E:<stderr>` |
| `home` | 路径字符串 |

语义对齐：

- `rename` **目标已存在时拒绝**（当前 SFTP rename 在 OpenSSH 上如此）。先 `[ -e ] || [ -L ]`
  预检，再 `mv`；竞态窗口接受。
- `mkdir` 不递归；MCP 上传的“自动建父目录”用 `mkdirp`（`mkdir -p`）。
- `rm`（常驻 shell 内只处理短操作）：文件 `rm -f`；非递归目录用 `rmdir`，保留 MCP 现在
  “非递归也能删空目录”的语义；**递归目录不在常驻 shell 上执行**，改走独占长通道
  （`rm -rf`，与现有递归删除一致，且不跟随符号链接）。
- 递归删除的取消语义沿用 `command_exec` 的既有事实：关闭通道只是停止等待，远端 `rm`
  可能继续跑完；对外文案必须如实说明。
- 列表：`is_dir` 用 `[ -d ]`（跟随链接），`is_symlink` 用 `[ -L ]`，`is_file` 用 `[ -f ]`；
  符号链接目录既标 dir 又标 symlink，与前端现有展示兼容。
- `home`：`cd && pwd -P`，兜底 `printf '%s' "$HOME"`。

### 跨平台元数据

初始化时探测一次：

1. `stat -c '%s %a %Y' /` 可用 → GNU / busybox 风格；
2. 否则 `stat -f '%z %Lp %m' /` 可用 → BSD 风格；
3. 列目录优先 `find <dir> -mindepth 1 -maxdepth 1 -printf '%y\0%s\0%m\0%T@\0%f\0'`
   （GNU）；不支持则退回逐个条目 `stat` 的 POSIX 循环（busybox / BSD）。
4. 都不行 → 返回明确错误（“远端缺少 stat / find，无法列目录”），不静默降级成错误数据。

### 失效与重试

- 请求发出前通道已死（写失败 / 对端立刻 EOF）：只读操作（ls / stat / home）换新 shell
  重试一次；`mkdir` / `rename` / `rm` 这类可能已生效的操作不重试，直接报“结果未知”。
- 请求超时：作废通道；只读操作可重试一次，写操作报“结果未知”。
- 空闲回收与 `path_shell` 当前实现一致（复用 `SharedSlot::reap`）。

## 传输协议

### 下载

打开独占通道，远端执行 `sh -c 'exec cat -- "$1"' sh '<转义路径>'`。

- 客户端逐块读 `ChannelMsg::Data`，写入本地 `.part`，进度按字节数上报；
- `ChannelMsg::ExtendedData` 收集 stderr，结束后拼进错误文案；
- 完整性：下载前 `stat` 得到 `total`；读取超过 `total` 立即报“文件在传输中被修改”，
  少于 `total` 报“下载不完整”；收尾沿用现有 `.part → sync_all → rename` 与备份恢复逻辑；
- 取消：`eof` + `close` 通道，本地 `.part` 由现有清理逻辑删除；
- 预览图用 `head -c <上限>`（当前 50MB）；编辑器 / Agent 读取 ≤2MB 时用 `cat` 整读。

### 上传

打开独占通道，远端执行一个不依赖外部脚本文件的 `sh -c` wrapper（路径与大小经
`shell_escape` 作为参数传入）：

```
target=$1; size=$2; replace=$3
if [ -e "$target" ] || [ -L "$target" ]; then
  [ "$replace" = 1 ] || { echo E:EXISTS >&2; exit 3; }
  if [ -L "$target" ]; then
    real=$(readlink -f "$target" 2>/dev/null) && [ -n "$real" ] && target=$real
  fi
  mode=$(marcel_mode "$target")
fi
sidecar="$(dirname "$target")/.$(basename "$target").marcel-upload-$$"
trap 'rm -f "$sidecar"' EXIT HUP INT TERM
head -c "$size" > "$sidecar" || exit 4
got=$(wc -c < "$sidecar") || exit 4
[ "$got" = "$size" ] || { echo E:SHORT "$got" >&2; exit 5; }
[ -n "$mode" ] && chmod "$mode" "$sidecar" 2>/dev/null
mv -f "$sidecar" "$target" || exit 6
trap - EXIT
exit 0
```

要点：

- **wrapper 是独立 `sh -c`，不依赖常驻 shell 的初始化**：`marcel_mode`（`stat` 风格探测）
  与 `readlink -f` 可用性都在 wrapper 内部自带一次探测；相对通道启动的 470ms 可忽略，
  换来「取 mode + 解析链接 + 提交」在同一 shell 内完成，竞态窗口最小。
- **只在收到字节数与声明大小完全一致时提交**。取消 / 断线会让 `head` 提前 EOF，
  `wc -c` 不匹配 → 删除 sidecar、绝不 `mv`，不会把半截文件覆盖到目标。
- 目标已存在且 `replace=0`：立即失败（GUI 上传保持现状：不覆盖）。
- `replace=1`：编辑器、sysopen、Agent 写文件、MCP 上传。符号链接目标用 `readlink -f`
  解析后“写穿”（与现有 `commit_remote_target` 语义一致）；`readlink -f` 不可用时退化为
  替换链接本身。
- 权限位：提交前 `chmod` 还原旧目标 mode，失败只告警（数据已提交，不报错）。
- 客户端：逐块 `channel.data()`，结束 `eof()`，等待 `ExitStatus`；非 0 退出读 stderr
  翻成中文错误。通道在拿到 ExitStatus 前消失 → 报“提交结果未知”，不宣称成功。
- 取消：提前 `eof` + `close`，远端 wrapper 走短数据分支清理 sidecar。

### 未知大小的上传源（Android content:// pipe）

极少数 Android provider 返回 pipe，`fstat` 大小恒为 0；现有代码以 `size_known=false`
跳过完整性校验。这条路径保留，改用**两阶段提交**：

1. **数据通道**：`sh -c 'cat > "$1"' sh <sidecar>`，客户端流式写入；正常读到本地 EOF 后
   `eof()`，确认远端退出码为 0（`cat` 写入成功）；
2. **提交通道**：只有客户端确认“本地源已完整读到 EOF”才打开第二条通道执行提交——复用
   同一套符号链接解析、权限还原与 `mv`；
3. **取消 / 本地读失败**：不提交；尽力开一条清理通道删除 sidecar（进程崩溃时残留的
   sidecar 与现有 SFTP 实现的残留风险同级，不额外引入）。

已知大小的上传仍走单通道“声明大小 + 字节数校验”，不会在两个通道之间留下未提交的
sidecar 窗口；两阶段模式只服务罕见的未知大小 provider。

### 目录与批量

- **文件夹上传沿用现有管线**：本地收集 → 打包 zip（可取消、带进度）→ 上传 zip →
  远端 `unzip` 解压 → 删除临时包。只把“上传 zip”从 SFTP 换成上传通道；其余不动。
- 文件夹下载：当前没有该功能，本设计不新增。
- 多选文件上传：v1 仍逐文件流式上传，每文件一次通道启动（约 470ms）；从系统拖入的
  多文件已经走“临时目录 + 文件夹上传”，不受影响。若实测多选小文件体感明显，后续把
  多选打包成一个归档走文件夹管线，不引入新的分帧协议。

### 性能

- 元数据：常驻 shell，稳定后约 1 个 RTT。
- 正文：单通道流式，吞吐受 SSH 窗口 / RTT 限制；旧实现用并发 READ 预取绕过 RTT，
  新实现没有。先在局域网与 100ms RTT 环境实测，若吞吐不可接受，再评估并行分片下载
  （`dd if=... skip=... count=...` 多通道）或调大窗口，作为后续优化项，不进 v1。
- 每条载荷通道的 shell 启动成本只落在“本来就要传一会儿”的场景；编辑保存、Agent 单文件
  读写与旧 `open_sftp` 的三次往返基本同量级。

## 调用面迁移

| 调用面 | 当前 | 迁移后 |
|---|---|---|
| `sftp_list_dir` | 共享 SFTP | `shell_fs::list` |
| `sftp_mkdir` | 共享 SFTP | `shell_fs::mkdir` |
| `sftp_rename` | 共享 SFTP | `shell_fs::rename` |
| `sftp_remove` | SFTP 递归 | 文件走 `shell_fs::rm -f`；递归目录走独占长通道 `rm -rf` |
| `sftp_remove_via_shell` | shell `rm -rf` | 保留现状（`command_exec`）；语义与上面一致 |
| `sftp_home_dir` | SFTP canonicalize | `shell_fs::home` |
| `sftp_get_mtime` | 共享 SFTP | `shell_fs::stat` |
| `sftp_read_file` | SFTP 整读 | 下载通道整读（≤2MB） |
| `sftp_write_file` | SFTP 写 + 提交 | 上传通道 + commit |
| `sftp_download_stream` | 裸 SFTP 预取 | 下载通道 |
| `sftp_upload_stream` | SFTP 流式 | 上传通道 |
| `sftp_upload_folder_stream` | zip + SFTP 上传 + unzip | zip + 上传通道 + unzip |
| `sftp_preview_image` | SFTP 整读 | stat + 下载通道（`head -c`） |
| `sftp_sysopen` | SFTP 下载/回传 | 下载 / 上传通道 |
| `sftp_paste_entry` | 共享 SFTP 列目录 + rename | shell 列目录；剪切直接 `mv` |
| `sftp_extract/compress` | shell | 不变 |
| Agent `read/write/list` | `SftpBackend` | `ShellBackend`（list 走 shell，read/write 走通道） |
| Agent `upload_file/download_file` | `open_sftp` / `open_sftp_raw` | 上传 / 下载通道 |
| Agent `remote_file_exists` | SFTP stat | `shell_fs::stat` |
| MCP `sftp_list` | SFTP read_dir | `shell_fs::list`（可补上现在恒为 `None` 的 mtime） |
| MCP `sftp_upload` | 整文件进内存 + SFTP | 流式上传（顺带修掉大文件 OOM） |
| MCP `sftp_download` | 整文件进内存 + SFTP | 流式下载 |
| MCP `sftp_delete` | SFTP 删除 | 非递归走 `rm -f` / `rmdir`，递归走独占长通道；保留现有 `check_remote_path` 权限闸门 |

## 安全

- 所有路径先 `validate_sftp_remote_path`（绝对路径、拒绝 `..` / NUL），再 `shell_escape`；
  shell 函数内部只使用 `$1` / `$2`，不把路径拼进脚本文本，避免注入。
- 删除：GUI 与 Agent 的删除本来就是对应用户 / 模型意图；MCP `sftp_delete` 保留
  `external_executor::check_remote_path`（受保护路径策略），并在 `shell_fs::rm` 层拒绝
  `"/"`（防止 `rm -rf /`）。
- 上传 wrapper 的 sidecar 由 `dirname` / `basename` 派生，路径经参数传入；`trap` 保证
  失败 / 取消都删除临时文件。
- 「快速删除」「压缩」「解压」「粘贴」继续走现有 `command_exec`（含远端长任务超时与
  取消语义），不变；普通递归删除与 MCP 递归删除走独占长通道，语义与「快速删除」一致。

## 错误与失败语义

- 远端缺少必要命令（`sh` / `cat` / `head` / `stat` / `find` / `readlink`）：报出具体缺哪个、
  文件功能不可用；不退回 SFTP。
- exec 被禁止（如 `ForceCommand internal-sftp`）：连接本身可用的情况下文件功能报
  “当前服务器禁止命令通道”，终端同样不可用时用户能自行判断。
- 通道在提交前消失：上传报“提交结果未知，请刷新确认”，下载清理 `.part` 并报错。
- 权限还原失败：只 `log::warn!`，不影响已提交的数据（与现状一致）。
- 超时：元数据操作按请求类型决定是否重试；传输用“无数据进展”超时或沿用调用方超时，
  不做固定 120s 硬切。

## 测试策略

- **协议纯逻辑**：请求编码、NUL 记录解析、GNU / BSD / busybox 三种 `stat` / `find` 输出
  的解析、错误码映射 —— 全部普通单测。
- **真实 sh**：`#[cfg(unix)]` 用本机 `sh` 跑一遍启动、ls / stat / mkdir / rename / rm /
  home，以及上传 wrapper 的正常 / 短数据 / 取消路径（参考 `path_shell` 现有测试）。
  Windows CI 跳过。
- **伪后端**：把命令编排从具体实现里抽出来，用假 `ShellFs` / 假传输实现测试 GUI 命令的
  编排、取消、事件、错误文案（替换现在基于假 `SftpSession` 的测试）。
- **手工矩阵**（需在发布前执行）：
  - SFTP 被 chroot、shell 正常的服务器：GUI 浏览到 `/`、上传 / 下载 / 编辑 / 预览；
  - GNU / busybox（Alpine）/ BSD（如可用）三种远端；
  - 大文件（>1GB）上传下载、传输中取消、传输中断线；
  - 已有目标覆盖 / 不覆盖、权限位（0600 / 0755）保留、符号链接写穿；
  - JumpServer/koko 堡垒机：长上传期间是否触发空闲计时（需要实测）；
  - MCP 四工具 + Agent 读写删。

## 实施顺序（计划阶段细化）

1. `shell_fs` 常驻 shell + 协议 + 单测 / 真实 sh 测试；把 `@` 补全迁过来。
2. 元数据类命令迁移（list / mkdir / rename / remove / home / mtime）；更新相关测试。
3. 下载 / 上传通道与共享流式核心；迁移 `sftp_download_stream` / `sftp_upload_stream` /
   `sftp_read_file` / `sftp_write_file` / 预览 / sysopen。
4. Agent `SftpBackend` → `ShellBackend`，迁移 transfer / probe。
5. MCP `SftpExecutor` 迁移并改为流式。
6. 文件夹上传、粘贴、递归删除长通道与快速删除收口；删除 `open_sftp_raw` 与 `path_shell.rs`。
7. 手工矩阵验证；如吞吐不达标再评估并行分片（不进 v1）。

## 已定决策（评审时可推翻）

- 元数据 shell 不承载二进制；二进制一律独占通道。
- 常驻 shell 只做短操作；递归目录删除走独占长通道，不占用元数据 shell。
- 上传 wrapper 自带 `stat` / `readlink` 探测，不依赖常驻 shell 的初始化。
- 未知大小上传（content:// pipe）用两阶段提交保留支持。
- 非递归删除目录保留“可删空目录”语义（`rmdir`）。
- 文件夹上传保留 zip + unzip 管线，不切 tar。
- 多选文件 v1 逐文件上传；批量归档优化延后。
- `rename` 目标已存在即拒绝，保持与 OpenSSH SFTP 一致。
- 上传对符号链接“写穿”目标，`readlink -f` 不可用时替换链接。
- MCP 删除保留受保护路径闸门，并额外拒绝 `/`。
- 同步 SFTP 存储与 `russh-sftp` 依赖保留不动。
- 含换行符的路径在 shell 文件操作层明确报错（列表仍可展示）。
