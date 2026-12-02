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
- 会话内的文件操作**完全不使用 SFTP 协议**（不开 SFTP 子系统、不做兜底）。迁移完成后，
  除同步存储适配器外，工程里不再有任何代码打开 SFTP 会话。
  - 用编译期约束防止回退：`SshManager::open_sftp` / `with_shared_sftp` 增加一个只有同步
    模块能构造的令牌参数（`crate::sync::storage::SyncSftpAccess`，构造函数
    `pub(in crate::sync)`）。会话文件功能里新写的 SFTP 调用拿不到令牌，编译失败，不靠人工
    审查。（不能直接把方法可见性写成 `pub(in crate::sync)`：可见性路径必须是方法所在模块的
    祖先模块，而这些方法定义在 `crate::ssh` 里。）
  - 范围只限**协议**：Tauri 命令名、MCP 工具名、事件名、模块名里的 `sftp_*` 字样保留，
    属于对外契约（MCP 外部调用方依赖工具名），不改名。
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
- 路径一律先经 `validate_sftp_remote_path`；不允许把外部字符串拼进 shell 脚本文本。
  - 常驻 shell：请求写进 `sh` 的 stdin，由 `sh` 自己解析，路径用 `shell_escape`
    （单引号字符串可跨行，含 `\n` 的路径也能正确传递）。
  - 独占 exec 通道：sshd 会用**用户的登录 shell** 执行 `$SHELL -c '<命令>'`，登录 shell
    可能是 csh / tcsh / fish。csh 不允许单引号内换行，fish 的转义规则也不同，所以命令行
    必须与登录 shell 无关：脚本体写成**单行**（`;` 连接、不含单引号与 `!`），路径参数
    用**八进制转义编码**（见「exec 通道参数编码」）。
- **前置验证**：JumpServer / koko 堡垒机是否支持 exec 通道须在动工前实测。本设计以 exec
  可用为硬前提且不做 SFTP 兜底；若 koko 拒绝 exec，堡垒机用户的文件功能会从可用变为
  不可用，需先就堡垒机场景另行决策后再进入实施。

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

每次写一个请求：`marcel_<op> '<shell_escape 后的路径>' [附加参数] <id>\n`。

响应是 NUL 分隔记录，以 `__MARCEL_FS_BEGIN__:<id>` 开头、`__MARCEL_FS_END__:<id>` 结尾
（沿用 `path_shell` 的长标记，降低与文件名撞车的概率）。

含 `\n` / `\r` 的路径**不需要拒绝**：`shell_escape` 产生的单引号字符串可以跨行，`sh`
会一直读到闭合引号；响应以 NUL 分帧，文件名里的换行也不会破坏帧（`path_shell` 已有
测试 `keeps_names_with_newlines_and_unicode`）。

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
- `rename` **只在同一文件系统内执行**：先比较源与目标父目录的设备号（GNU / busybox
  `stat -c %d`，BSD `stat -f %d`），不同则返回 `E:xdev`。跨文件系统的 `mv` 实际是复制 + 删除，
  大目录要跑数分钟：会占住常驻 shell、触发超时作废通道，关通道时 `sh` 收到 HUP 还可能把
  `mv` 打断在一半，留下半拷贝目标。`E:xdev` 由调用方（粘贴的“剪切”）改走独占长通道执行
  `mv`，与递归删除同一套长任务 / 取消语义。
- `mkdir` 不递归；MCP 上传的“自动建父目录”用 `mkdirp`（`mkdir -p`）。
- `rm`（常驻 shell 内只处理短操作）：文件 `rm -f`；非递归目录用 `rmdir`，保留 MCP 现在
  “非递归也能删空目录”的语义；**递归目录不在常驻 shell 上执行**，改走独占长通道
  （`rm -rf`，与现有递归删除一致，且不跟随符号链接）。
- 递归删除的取消语义沿用 `command_exec` 的既有事实：关闭通道只是停止等待，远端 `rm`
  可能继续跑完；对外文案必须如实说明。
- 列表：`is_dir` 用 `[ -d ]`（跟随链接），`is_symlink` 用 `[ -L ]`，`is_file` 用 `[ -f ]`；
  符号链接目录既标 dir 又标 symlink，与前端现有展示兼容。
- `home`：`(cd && pwd -P)`，兜底 `printf '%s' "$HOME"`。放在子 shell 里执行，不改变常驻
  shell 自己的工作目录。

### 跨平台元数据

初始化时探测一次：

1. `stat -c '%s %a %Y' /` 可用 → GNU / busybox 风格；
2. 否则 `stat -f '%z %Lp %m' /` 可用 → BSD 风格；
3. 列目录优先 `find <dir> -mindepth 1 -maxdepth 1 -printf '%y\0%Y\0%s\0%m\0%T@\0%f\0'`
   （GNU）。`%y` 不跟随链接（给出 `l`），`%Y` 跟随链接（给出所指类型），两者合起来才能
   让“指向目录的符号链接”既标 dir 又标 symlink；悬空链接的 `%Y` 为 `N`。
   不支持 `-printf` 时退回 POSIX 方案（busybox / BSD）：**一次** `stat` 调用批量处理
   `"$p".* "$p"*` 展开出的全部条目，超过 ARG_MAX 时分批。不能逐个条目 fork `stat`：
   上万条目的目录（如 `/usr/lib`）会远超请求超时。
4. 都不行 → 返回明确错误（“远端缺少 stat / find，无法列目录”），不静默降级成错误数据。
5. mtime 统一按**整秒**解析：GNU `%T@` 带小数（`1700000000.123…`），`stat -c %Y` 与 BSD
   `%m` 是整数。列表、`stat`、`sftp_get_mtime` 必须同一口径，否则编辑冲突检测会误报。

### 失效与重试

- 请求发出前通道已死（写失败 / 对端立刻 EOF）：只读操作（ls / stat / home）换新 shell
  重试一次；`mkdir` / `rename` / `rm` 这类可能已生效的操作不重试，直接报“结果未知”。
- 请求超时：作废通道；只读操作可重试一次，写操作报“结果未知”。
- 空闲回收与 `path_shell` 当前实现一致（复用 `SharedSlot::reap`）。

## 传输协议

### exec 通道参数编码

独占通道的命令行会先经过用户登录 shell 解析，所以所有路径参数都编码成**每个字节一个
八进制转义**（`/a` → `'\057\141'`），由脚本在 `sh` 里用 `printf` 还原：

```
p=$(printf "$1"; printf x); p=${p%x}
```

- 编码后只剩 `\`、数字和外层单引号：sh / bash / zsh / fish / csh 都把它当字面量
  （fish 单引号内只转义 `\'` 与 `\\`，而编码结果里 `\` 后面总是数字）；
- 格式串里只有 `\ooo` 转义、没有 `%`，`printf` 不会误解析；八进制转义是 POSIX `printf` 的标准能力；
- 追加 `x` 再去掉，是为了保住命令替换会吞掉的尾部换行；
- 含换行、单引号、非 UTF-8 字节的路径都能原样传递，不需要任何路径限制。

脚本体是单行（`;` 连接），用 `sh -c '<脚本>' sh <编码参数…>` 执行；脚本体内不出现单引号与 `!`。
下文为了可读写成多行，实现时要拼成一行。

### 下载

打开独占通道，远端执行 `sh -c 'p=…解码 $1…; exec cat -- "$p"' sh '<编码路径>'`。

- 客户端逐块读 `ChannelMsg::Data`，写入本地 `.part`，进度按字节数上报；
- `ChannelMsg::ExtendedData` 收集 stderr，结束后拼进错误文案；
- 完整性：下载前 `stat` 得到 `total`；读取超过 `total` 立即报“文件在传输中被修改”，
  少于 `total` 报“下载不完整”；收尾沿用现有 `.part → sync_all → rename` 与备份恢复逻辑；
- 成功的判据是**字节数等于 `total` 且 ExitStatus 为 0**，两者缺一不可。通道在拿到
  ExitStatus 之前就关闭，按失败处理（清理 `.part`、报错），不能只凭字节数宣称成功；
- 取消：`eof` + `close` 通道，本地 `.part` 由现有清理逻辑删除；
- 预览图用 `head -c <上限>`（当前 50MB）；编辑器 / Agent 读取 ≤2MB 时用 `cat` 整读。

### 上传

打开独占通道，远端执行一个不依赖外部脚本文件的 `sh -c` wrapper（路径经八进制编码、
大小与 replace 是纯数字，作为参数传入；实现时拼成单行）：

```
mode=; real=
target=$(printf "$1"; printf x); target=${target%x}; size=$2; replace=$3
marcel_mode() { stat -c %a "$1" 2>/dev/null || stat -f %Lp "$1" 2>/dev/null; }
u=$(umask); umask 077
if [ -e "$target" ] || [ -L "$target" ]; then
  [ "$replace" = 1 ] || { echo E:EXISTS >&2; exit 3; }
  if [ -L "$target" ]; then
    real=$(readlink -f "$target" 2>/dev/null) && [ -n "$real" ] && target=$real
  fi
fi
[ -d "$target" ] && { echo E:ISDIR >&2; exit 7; }
[ -e "$target" ] && mode=$(marcel_mode "$target")
[ -n "$mode" ] || mode=$(printf %o $(( 0666 & ~0$u )))
dir=${target%/*}; base=${target##*/}
sidecar="$dir/.$base.marcel-upload-$$"
trap 'rm -f "$sidecar"' EXIT
trap 'rm -f "$sidecar"; exit 1' HUP INT TERM
head -c "$size" > "$sidecar" || exit 4
got=$(wc -c < "$sidecar") || exit 4
[ "$got" -eq "$size" ] || { echo E:SHORT "$got" >&2; exit 5; }
chmod "$mode" "$sidecar" 2>/dev/null
mv -f "$sidecar" "$target" || exit 6
trap - EXIT
exit 0
```

要点：

- **目标是目录时拒绝**（`E:ISDIR`）。这一步必须放在符号链接解析之后：否则 `mv -f` 会把
  sidecar **移进**该目录并返回 0，表面上传成功，实际在目录里留下一个隐藏文件。
  与现有 `commit_remote_temp_file` 的“目标路径已存在同名目录”一致。
- `wc -c` 用**数值比较** `-eq`：BSD / macOS 的 `wc -c` 输出带前导空格（`"       5"`），
  按字符串比较永远不相等。
- 信号 trap 必须自己 `exit`：POSIX sh 里给 HUP / INT / TERM 设 trap 会替换掉默认的退出动作，
  handler 跑完后脚本会继续往下执行。EXIT trap 单独设置，只负责清理。
- `mode=` / `real=` 显式清空，不继承同名环境变量。
- `umask 077`：sidecar 在传输期间只对本人可读，避免覆盖 0600 文件时内容短暂外泄。
  目标原本不存在时，提交前按**原 umask** 算出常规权限（`0666 & ~umask`）再 `chmod`，
  保证新建文件的最终权限与现状一致。
- sidecar 路径用参数展开（`${target%/*}`）派生，不用 `dirname` / `basename`：命令替换会
  吞掉文件名的尾部换行。目标是 `/x` 时 `dir` 为空，sidecar 为 `/.x.…`，仍然正确。
  `readlink -f` 结果走命令替换，指向“以换行结尾的文件名”的链接会被解析错，这种情况接受。

- **wrapper 是独立 `sh -c`，不依赖常驻 shell 的初始化**：`marcel_mode`（GNU / BSD 两种
  `stat` 依次尝试）与 `readlink -f` 可用性都在 wrapper 内部自带；相对通道启动的 470ms 可忽略，
  换来「取 mode + 解析链接 + 提交」在同一 shell 内完成，竞态窗口最小。
- **只在收到字节数与声明大小完全一致时提交**。取消 / 断线会让 `head` 提前 EOF，
  `wc -c` 不匹配 → 删除 sidecar、绝不 `mv`，不会把半截文件覆盖到目标。
- 目标已存在且 `replace=0`：立即失败（GUI 上传保持现状：不覆盖）。
- `replace=1`：编辑器、sysopen、Agent 写文件、MCP 上传。符号链接目标用 `readlink -f`
  解析后“写穿”（与现有 `commit_remote_target` 语义一致）；`readlink -f` 不可用时退化为
  替换链接本身。
- 权限位：提交前 `chmod` 还原旧目标 mode（新文件用原 umask 下的默认权限），失败只告警
  （数据照常提交，不报错）。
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

- 所有路径先 `validate_sftp_remote_path`（绝对路径、拒绝 `..` / NUL）。常驻 shell 用
  `shell_escape`，独占通道用八进制编码；脚本内部只使用 `$1` / `$2`，不把路径拼进脚本文本，
  避免注入。
- 删除：GUI 与 Agent 的删除本来就对应用户 / 模型的意图；MCP `sftp_delete` 保留
  `external_executor::check_remote_path`（受保护路径策略）。
- 删除路径的规范化与拒绝放在**常驻 shell 删除与独占长通道递归删除共用的入口**，不能只放在
  `shell_fs::rm`（递归删除不经过它，而 `rm -rf /` 恰恰是递归场景）：
  - 先去掉末尾的 `/`：`rm -rf /a/link/` 会顺着“末尾带斜杠的符号链接”删掉目标目录的内容，
    违背“不跟随符号链接”；
  - 规范化后为 `/` 的一律拒绝。
- 上传 wrapper 的 sidecar 用参数展开派生，路径经参数传入；`trap` 保证失败 / 取消 / 收到
  信号时都删除临时文件。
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

- **协议纯逻辑**：请求编码、八进制参数编码、NUL 记录解析、GNU / BSD / busybox 三种
  `stat` / `find` 输出的解析（含 `%T@` 小数秒截断、`%y`/`%Y` 组合）、错误码映射、删除路径
  规范化（尾 `/`、拒绝 `/`）—— 全部普通单测。
- **编码往返**：`#[cfg(unix)]` 用本机 `sh` 解码含换行、尾部换行、单引号、`%`、`\`、非 UTF-8
  字节的路径，断言逐字节一致。
- **真实 sh**：`#[cfg(unix)]` 用本机 `sh` 跑一遍启动、ls / stat / mkdir / rename / rm /
  home，以及上传 wrapper 的正常 / 短数据 / 取消 / 目标是目录 / 符号链接写穿 / 新文件权限
  路径（参考 `path_shell` 现有测试）。
  Windows CI 跳过。
- **伪后端**：把命令编排从具体实现里抽出来，用假 `ShellFs` / 假传输实现测试 GUI 命令的
  编排、取消、事件、错误文案（替换现在基于假 `SftpSession` 的测试）。
- **手工矩阵**（需在发布前执行）：
  - SFTP 被 chroot、shell 正常的服务器：GUI 浏览到 `/`、上传 / 下载 / 编辑 / 预览；
  - GNU / busybox（Alpine）/ BSD（如可用）三种远端；
  - 大文件（>1GB）上传下载、传输中取消、传输中断线；
  - 已有目标覆盖 / 不覆盖、权限位（0600 / 0755）保留、符号链接写穿；
  - JumpServer/koko 堡垒机：是否支持 exec（**动工前**验证，见「约束」）；长上传期间是否
    触发空闲计时；
  - 登录 shell 为 fish / tcsh 的账号：上传 / 下载 / 递归删除（验证命令行与登录 shell 无关）；
  - 跨文件系统剪切粘贴（`E:xdev` 改走长通道）；
  - MCP 四工具 + Agent 读写删。

## 实施顺序（计划阶段细化）

1. `shell_fs` 常驻 shell + 协议 + 单测 / 真实 sh 测试；把 `@` 补全迁过来。
2. 元数据类命令迁移（list / mkdir / rename / remove / home / mtime）；更新相关测试。
3. 下载 / 上传通道与共享流式核心；迁移 `sftp_download_stream` / `sftp_upload_stream` /
   `sftp_read_file` / `sftp_write_file` / 预览 / sysopen。
4. Agent `SftpBackend` → `ShellBackend`，迁移 transfer / probe。
5. MCP `SftpExecutor` 迁移并改为流式。
6. 文件夹上传、粘贴、递归删除长通道与快速删除收口；删除 `open_sftp_raw` 与 `path_shell.rs`；
   给 `open_sftp` / `with_shared_sftp` 加上同步专用的 `SyncSftpAccess` 令牌参数，编译通过即
   证明会话文件功能里已没有残留的 SFTP 调用。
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
- MCP 删除保留受保护路径闸门；所有删除路径在共用入口去掉尾 `/` 并拒绝 `/`。
- 会话文件功能零 SFTP 协议调用，`SshManager` 的 SFTP 入口要求同步专用令牌，由编译器把关。
- `sftp_*` 命令名 / 工具名 / 事件名保留（对外契约），只替换实现。
- 同步 SFTP 存储与 `russh-sftp` 依赖保留不动。
- 不限制路径字符：常驻 shell 用 `shell_escape`（可跨行），独占通道用八进制编码 + 单行脚本，
  与登录 shell 种类无关。
- `rename` 不跨文件系统；跨设备的剪切由调用方改走独占长通道。
- 上传 sidecar 以 `umask 077` 创建，提交前还原权限。
