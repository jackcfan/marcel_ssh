//! 常驻文件 shell 的线协议：请求行、回复截取、NUL 记录解析与错误码映射。
//!
//! 远端输出属于不可信输入：字段数不对、数字字段非数字都必须收敛成
//! `FsErrorKind::Failed` 或惰性默认值，绝不能 panic —— 一个恶意 / 异常的
//! 远端 shell 不能让本地进程崩掉。
//!
//! 运行时（`shell_fs` 模块）已经在消费这些函数；`ShellEntry` / `ShellStat` 的
//! 部分字段要等文件管理器 / Agent / MCP 迁移（后续任务）才被读到，在那之前
//! 非测试构建仍会把它们判成 dead_code，所以暂时保留这个模块级 allow。
#![allow(dead_code)]

use crate::util::shell_escape;

pub(crate) const BEGIN_MARK: &str = "__MARCEL_FS_BEGIN__";
pub(crate) const END_MARK: &str = "__MARCEL_FS_END__";
pub(crate) const READY_MARK: &str = "__MARCEL_FS_READY__";

/// 一条 `ls` 记录。
///
/// `mode` 的类型位取 **lstat** 类型（指向目录的符号链接是 `S_IFLNK`），而
/// `is_dir` / `is_file` 取跟随链接后的类型 —— 前端要同时显示“是目录”和
/// “是符号链接”，两者缺一不可。悬空链接 `is_dir == is_file == false`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShellEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_file: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub mode: u32,
    pub mtime: u64,
}

/// `stat` 的结果，语义与 SFTP `metadata` 对齐：数值跟随链接，`is_symlink` 单独给出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ShellStat {
    pub is_dir: bool,
    pub is_file: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub mode: u32,
    pub mtime: u64,
}

/// 远端明确拒绝某次操作的原因。`Failed` 携带远端 stderr 原文（已按需翻译成中文）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FsErrorKind {
    Missing,
    NotDir,
    Denied,
    Exists,
    MissingParent,
    CrossDevice,
    IsDir,
    Failed(String),
}

/// 初始化时探测出的远端能力组合。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Dialect {
    pub lister: Lister,
    pub stat: StatFlavor,
}

/// 列目录方言：GNU `find -printf`，或可移植的 shell 循环 + 批量 `stat`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lister {
    GnuFind,
    Posix,
}

/// `stat` 方言：GNU / busybox（`-c`）、BSD（`-f`）、均不可用。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatFlavor {
    Gnu,
    Bsd,
    None,
}

/// 一次请求写进常驻 shell stdin 的那一行：`marcel_<op> '<arg>'… <id>\n`。
///
/// 参数经 [`shell_escape`] 变成单引号字符串。单引号字符串可以跨行，所以含 `\n`
/// 的路径也能原样传给 `sh`，不需要拒绝或额外编码（八进制编码只用于独占 exec 通道）。
pub(crate) fn request_line(op: &str, args: &[&str], id: u64) -> String {
    let mut line = format!("marcel_{op}");
    for arg in args {
        line.push(' ');
        line.push_str(&shell_escape(arg));
    }
    line.push(' ');
    line.push_str(&id.to_string());
    line.push('\n');
    line
}

/// 在累积的 stdout 里找第 `id` 次请求的完整回复；还没收全返回 `None`。
///
/// 沿用旧补全 shell 的做法：超时后整条通道作废重建，不做流内重同步，所以这里
/// 只需要处理“按 id 找一对标记”，不需要处理错位。
pub(crate) fn take_reply(buf: &[u8], id: u64) -> Option<&[u8]> {
    let begin = format!("{BEGIN_MARK}:{id}\0");
    let end = format!("{END_MARK}:{id}\0");
    let start = find(buf, begin.as_bytes())? + begin.len();
    let stop = start + find(&buf[start..], end.as_bytes())?;
    Some(&buf[start..stop])
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 识别启动时的 READY 行：`__MARCEL_FS_READY__:<版本>:<find|posix>:<gnu|bsd|none>\0`。
///
/// 允许提示信息（motd）在标记之前；版本号必须是数字 —— 如果远端把脚本原文回显了
/// 出来（例如 `$((40+2))`），这行就不是真实探测结果，返回 `None`。
pub(crate) fn parse_ready(buf: &[u8]) -> Option<Dialect> {
    let start = find(buf, READY_MARK.as_bytes())? + READY_MARK.len();
    let rest = &buf[start..];
    let end = rest.iter().position(|b| *b == 0)?;
    let line = std::str::from_utf8(&rest[..end]).ok()?;
    let mut parts = line.strip_prefix(':')?.split(':');
    parts.next()?.parse::<u64>().ok()?;
    let lister = match parts.next()? {
        "find" => Lister::GnuFind,
        "posix" => Lister::Posix,
        _ => return None,
    };
    let stat = match parts.next()? {
        "gnu" => StatFlavor::Gnu,
        "bsd" => StatFlavor::Bsd,
        "none" => StatFlavor::None,
        _ => return None,
    };
    if parts.next().is_some() {
        return None;
    }
    Some(Dialect { lister, stat })
}

/// 解析 `ls` 回复：每条记录 6 个 NUL 分隔字段（ltype / ftype / size / perm / mtime / name）。
pub(crate) fn parse_list(reply: &[u8]) -> Result<Vec<ShellEntry>, FsErrorKind> {
    if reply.is_empty() {
        // 空回复 = 空目录（目录不可列会显式回一条 `E:…`）。这是合法结果，不是错误。
        return Ok(Vec::new());
    }
    if let Some(error) = error_record(reply) {
        return Err(error);
    }
    let mut fields: Vec<&[u8]> = reply.split(|b| *b == 0).collect();
    // 每条记录最后一个字段后面跟着记录终止 NUL，split 会多出一个空片段。
    if matches!(fields.last(), Some(last) if last.is_empty()) {
        fields.pop();
    }
    if fields.len() % 6 != 0 {
        return Err(FsErrorKind::Failed(format!(
            "列目录记录字段数应为 6 的倍数，实为 {}",
            fields.len()
        )));
    }
    let mut entries = Vec::with_capacity(fields.len() / 6);
    for rec in fields.chunks_exact(6) {
        let ltype = rec[0];
        let ftype = rec[1];
        entries.push(ShellEntry {
            name: String::from_utf8_lossy(rec[5]).into_owned(),
            is_dir: ftype == b"d",
            is_file: ftype == b"f",
            is_symlink: ltype == b"l",
            size: parse_u64(rec[2]),
            mode: type_bits(ltype) | parse_perm(rec[3]),
            mtime: parse_mtime(rec[4]),
        });
    }
    Ok(entries)
}

/// 解析 `stat` 回复：5 个字段（ftype / link / size / perm / mtime），或一条 `E:…`。
pub(crate) fn parse_stat(reply: &[u8]) -> Result<ShellStat, FsErrorKind> {
    let body = trim_nul(reply);
    if body.is_empty() {
        return Err(FsErrorKind::Failed("stat 回复为空".into()));
    }
    if let Some(error) = error_record(body) {
        return Err(error);
    }
    let fields: Vec<&[u8]> = body.split(|b| *b == 0).collect();
    if fields.len() != 5 {
        return Err(FsErrorKind::Failed(format!(
            "stat 记录字段数应为 5，实为 {}",
            fields.len()
        )));
    }
    let ftype = fields[0];
    Ok(ShellStat {
        is_dir: ftype == b"d",
        is_file: ftype == b"f",
        is_symlink: fields[1] == b"1",
        size: parse_u64(fields[2]),
        mode: type_bits(ftype) | parse_perm(fields[3]),
        mtime: parse_mtime(fields[4]),
    })
}

/// 解析无返回值的操作：`OK` 或 `E:<reason>`。
pub(crate) fn parse_unit(reply: &[u8]) -> Result<(), FsErrorKind> {
    let body = trim_nul(reply);
    if body == b"OK" {
        return Ok(());
    }
    if let Some(error) = error_record(body) {
        return Err(error);
    }
    Err(FsErrorKind::Failed(format!(
        "无法识别的操作回复：{}",
        String::from_utf8_lossy(body)
    )))
}

/// 解析纯文本回复（当前只有 `home`）：原样返回，`E:` 开头按错误处理。
pub(crate) fn parse_text(reply: &[u8]) -> Result<String, FsErrorKind> {
    let body = trim_nul(reply);
    if body.is_empty() {
        return Err(FsErrorKind::Failed("回复为空".into()));
    }
    if let Some(error) = error_record(body) {
        return Err(error);
    }
    Ok(String::from_utf8_lossy(body).into_owned())
}

fn trim_nul(b: &[u8]) -> &[u8] {
    let mut end = b.len();
    while end > 0 && b[end - 1] == 0 {
        end -= 1;
    }
    &b[..end]
}

/// 回复以 `E:` 开头时（错误记录），取到第一个 NUL 为止映射成错误。
fn error_record(reply: &[u8]) -> Option<FsErrorKind> {
    if reply.first() != Some(&b'E') || reply.get(1) != Some(&b':') {
        return None;
    }
    let end = reply.iter().position(|b| *b == 0).unwrap_or(reply.len());
    Some(map_error(&reply[..end]))
}

fn map_error(raw: &[u8]) -> FsErrorKind {
    let text = String::from_utf8_lossy(raw);
    let reason = text.strip_prefix("E:").unwrap_or(text.as_ref());
    match reason {
        "missing" => FsErrorKind::Missing,
        "notdir" => FsErrorKind::NotDir,
        "denied" => FsErrorKind::Denied,
        "exists" => FsErrorKind::Exists,
        "missing-parent" => FsErrorKind::MissingParent,
        "xdev" => FsErrorKind::CrossDevice,
        "isdir" => FsErrorKind::IsDir,
        other => FsErrorKind::Failed(other.to_string()),
    }
}

/// `ltype` / `ftype` 单字符 → `S_IFMT` 类型位；`o` 等无法细分的类型为 0。
fn type_bits(t: &[u8]) -> u32 {
    match t {
        [b'd'] => 0o040000,
        [b'f'] => 0o100000,
        [b'l'] => 0o120000,
        [b'p'] => 0o010000,
        [b's'] => 0o140000,
        [b'c'] => 0o020000,
        [b'b'] => 0o060000,
        _ => 0,
    }
}

/// 数字字段缺失 / 非数字按 0：远端少给一个字段不该让整次列目录失败。
fn parse_u64(raw: &[u8]) -> u64 {
    String::from_utf8_lossy(raw).trim().parse().unwrap_or(0)
}

/// 权限位字段是八进制（`644` / `0755`）；不合法同样按 0。
fn parse_perm(raw: &[u8]) -> u32 {
    u32::from_str_radix(String::from_utf8_lossy(raw).trim(), 8).unwrap_or(0)
}

/// GNU `%T@` 带小数（`1700000000.123…`），统一截到整秒。
///
/// 列表、`stat`、`sftp_get_mtime` 必须同一口径，否则编辑冲突检测会误报。
fn parse_mtime(raw: &[u8]) -> u64 {
    String::from_utf8_lossy(raw)
        .split(|c: char| c == '.' || c.is_ascii_whitespace())
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gnu_find_records() {
        let reply = b"d\0d\x004096\x00755\x001700000000.5\0sub\0l\0d\x007\x00777\x001700000001\0link\0l\0N\x003\x00777\x001\0dead\0";
        let v = parse_list(reply).unwrap();
        assert_eq!(
            (v[0].is_dir, v[0].is_symlink, v[0].mode, v[0].mtime),
            (true, false, 0o040755, 1700000000)
        );
        assert_eq!(
            (v[1].is_dir, v[1].is_symlink, v[1].mode),
            (true, true, 0o120777)
        );
        assert_eq!(
            (v[2].is_dir, v[2].is_file, v[2].is_symlink),
            (false, false, true)
        );
    }

    #[test]
    fn maps_error_codes() {
        assert_eq!(parse_unit(b"E:xdev\0"), Err(FsErrorKind::CrossDevice));
        assert_eq!(
            parse_unit(b"E:mv: busy\0"),
            Err(FsErrorKind::Failed("mv: busy".into()))
        );
    }

    #[test]
    fn parses_stat_records_from_init() {
        // 普通文件：marcel_stat 先输出 ftype/link，再接 stat -L 的 size/perm/mtime。
        let st = parse_stat(b"f\x000\x0010\x00640\x001700000000.25\x00").unwrap();
        assert_eq!((st.is_dir, st.is_file, st.is_symlink), (false, true, false));
        assert_eq!((st.size, st.mode, st.mtime), (10, 0o100640, 1700000000));

        let st = parse_stat(b"d\x000\x004096\x00755\x001700000001\x00").unwrap();
        assert_eq!((st.is_dir, st.is_file, st.is_symlink), (true, false, false));
        assert_eq!((st.size, st.mode, st.mtime), (4096, 0o040755, 1700000001));

        // 符号链接（指向目录）：数值跟随链接（ftype=d），link=1；类型位取跟随后的类型。
        let st = parse_stat(b"d\x001\x004096\x00750\x001700000002\x00").unwrap();
        assert_eq!((st.is_dir, st.is_symlink, st.mode), (true, true, 0o040750));

        // 悬空链接：marcel_stat 的 stat -L 失败，按 E:missing 返回，不存在 5 字段记录。
        assert_eq!(parse_stat(b"E:missing\x00"), Err(FsErrorKind::Missing));
        // 字段数不对是远端输出的坏数据，收敛成 Failed 而不是 panic。
        assert!(matches!(parse_stat(b"f\x00"), Err(FsErrorKind::Failed(_))));
    }

    #[test]
    fn parses_text_and_unit_ok() {
        // home 回复带尾随 NUL（init.sh 的 printf），不带也接受。
        assert_eq!(parse_text(b"/home/u\x00"), Ok("/home/u".to_string()));
        assert_eq!(parse_text(b"/home/u"), Ok("/home/u".to_string()));
        assert_eq!(parse_text(b"E:denied\x00"), Err(FsErrorKind::Denied));
        assert_eq!(parse_unit(b"OK\x00"), Ok(()));
        assert_eq!(parse_unit(b"OK"), Ok(()));
    }

    #[test]
    fn parses_ready_line() {
        assert_eq!(
            parse_ready(b"motd junk__MARCEL_FS_READY__:42:posix:bsd\0")
                .unwrap()
                .lister,
            Lister::Posix
        );
        assert!(parse_ready(b"__MARCEL_FS_READY__:$((40+2)):find:gnu\0").is_none());
    }

    #[test]
    fn request_line_escapes_and_keeps_newlines() {
        assert_eq!(request_line("ls", &["/a\nb"], 3), "marcel_ls '/a\nb' 3\n");
    }

    /// 自 `path_shell::takes_only_the_reply_for_the_requested_id` 迁移而来：
    /// 缓冲区里同时有 id 1 / id 2 的回复与前面的杂讯时，只取请求的那个 id。
    #[test]
    fn takes_only_the_reply_for_the_requested_id() {
        let buf = b"junk__MARCEL_FS_BEGIN__:1\0d\0d\x004096\x00755\x001700000000\0old\0__MARCEL_FS_END__:1\0\
__MARCEL_FS_BEGIN__:2\0d\0d\x004096\x00755\x001700000000\0bin\0f\0f\x0010\x00640\x001700000000\0.bashrc\0__MARCEL_FS_END__:2\0";
        let reply = take_reply(buf, 2).unwrap();
        let got: Vec<(String, bool)> = parse_list(reply)
            .unwrap()
            .into_iter()
            .map(|e| (e.name, e.is_dir))
            .collect();
        assert_eq!(
            got,
            vec![("bin".to_string(), true), (".bashrc".to_string(), false)]
        );
    }

    /// 自 `path_shell::incomplete_reply_is_not_taken` 迁移而来：缺 END 标记、END
    /// 未以 NUL 收尾、id 前缀误配（13 不是 1）都不算收全。
    #[test]
    fn incomplete_reply_is_not_taken() {
        assert!(take_reply(b"__MARCEL_FS_BEGIN__:3\0d\0", 3).is_none());
        assert!(take_reply(b"__MARCEL_FS_BEGIN__:3\0d\0__MARCEL_FS_END__:3", 3).is_none());
        assert!(take_reply(b"__MARCEL_FS_BEGIN__:13\0__MARCEL_FS_END__:13\0", 1).is_none());
    }
}
