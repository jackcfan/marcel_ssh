//! 远端文件操作去 SFTP 化所需的**纯函数**：参数编码、exec 命令拼装、删除目标归一化。
//!
//! **为什么不复用 `crate::util::shell_escape`**：那个函数适合常驻 `sh` 的 stdin
//! （`'` 用 `'\''` 转义）。这里生成的是 exclusive exec 命令，sshd 会先交给**用户的
//! 登录 shell**（可能是 csh / tcsh / fish）解析一遍。单引号转义在 csh 系里语义不同；
//! 把参数逐字节编码成 `\ooo` 再包一层单引号后，各种 shell 只会看到反斜杠和数字，
//! 不会触发各自的历史展开 / 变量替换 / 通配。

use crate::error::AppError;
use crate::util::validate_sftp_remote_path;

/// 把参数逐字节编码成 `\ooo` 并包上单引号：`"/a"` → `'\057\141'`。
///
/// 编码结果只含反斜杠、八进制数字和一层单引号，交给登录 shell 解析也安全；
/// 传进 `sh` 后，`printf "$n"` 会把格式串里的 `\ooo` 还原成原始字节。
pub(crate) fn octal_arg(s: &str) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(s.len() * 4 + 2);
    out.push('\'');
    for byte in s.bytes() {
        // 固定 3 位八进制：`\0` 与 `\00` 在 printf 里可能被相邻字符吞并。
        let _ = write!(out, "\\{byte:03o}");
    }
    out.push('\'');
    out
}

/// 返回把位置参数 `$n` 解码进变量 `var` 的语句。
///
/// 命令替换会吞掉所有尾部换行；先 `printf x` 顶住，再用 `${var%x}` 去掉这个哨兵，
/// 参数里的尾部换行才能原样保留。直接传参时参数已是 `octal_arg` 的产物（纯 `\ooo`），
/// 所以可以把它当 `printf` 的格式串来还原。
pub(crate) fn decode_arg(var: &str, n: usize) -> String {
    format!("{var}=$(printf \"${n}\"; printf x); {var}=${{{var}%x}};")
}

/// 拼出 `sh -c '<script>' sh <args...>` 形式的 exec 命令。
///
/// 脚本中的换行统一压成空格（exec 命令必须是单行）。`args` 由调用方预先编码
/// （路径用 [`octal_arg`]，数字直接 `to_string()`），这里不再处理。
///
/// # Panics
///
/// 脚本里出现 `'` 或 `!` 时 panic：脚本都是编译期常量，这两个字符会破坏外层
/// 单引号包裹 / 触发部分 shell 的历史展开，出现即程序写错了。
pub(crate) fn sh_command(script: &str, args: &[String]) -> String {
    let one_line = script.replace('\n', " ");
    if one_line.contains('\'') || one_line.contains('!') {
        panic!("shell 脚本常量不能包含单引号或感叹号: {one_line}");
    }
    format!("sh -c '{one_line}' sh {}", args.join(" "))
}

/// 校验并归一化删除目标：去掉末尾所有 `/`，拒绝空路径与根目录。
///
/// 删除符号链接时 `link/` 与 `link` 必须等价（末尾斜杠会改变 `rm` 对链接的语义），
/// 所以先剥斜杠再判断。`//` 经 [`validate_sftp_remote_path`] 已归一化成 `/`，
/// 剥掉后同样为空，一并拒绝。
pub(crate) fn normalize_delete_target(path: &str) -> Result<String, AppError> {
    let validated = validate_sftp_remote_path(path)?;
    let trimmed = validated.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "/" {
        return Err(AppError::Ssh("拒绝删除根目录 /".into()));
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn octal_arg_encodes_every_byte() {
        assert_eq!(octal_arg("/a"), r"'\057\141'");
        assert_eq!(octal_arg("x'%\n"), r"'\170\047\045\012'");
    }
    #[test]
    fn decode_arg_emits_sentinel_wrapped_command_substitution() {
        // 不依赖 sh 的纯逻辑测试：锁定固定格式，win32 CI 也能覆盖。
        assert_eq!(
            decode_arg("p", 1),
            "p=$(printf \"$1\"; printf x); p=${p%x};"
        );
    }
    #[test]
    fn sh_command_is_single_line() {
        let cmd = sh_command("a=1;\nb=2;\n", &[octal_arg("/x"), "5".into()]);
        assert!(!cmd.contains('\n'));
        assert_eq!(cmd, r"sh -c 'a=1; b=2; ' sh '\057\170' 5");
    }
    #[test]
    #[should_panic]
    fn sh_command_rejects_single_quote_in_script() {
        sh_command("echo 'x';", &[]);
    }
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
        for raw in [
            "/t/it's",
            "/t/100%",
            "/t/a\\b",
            "/t/多\n行",
            "/t/tail\n\n",
            "/t/ sp ",
        ] {
            let script = format!("{}printf %s \"$p\";", decode_arg("p", 1));
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(script.replace('\n', " "))
                .arg("sh")
                .arg(octal_arg(raw).trim_matches('\'')) // 直接传参时不经过外层 shell，去掉外引号
                .output()
                .unwrap();
            assert_eq!(String::from_utf8(out.stdout).unwrap(), raw);
        }
    }
}
