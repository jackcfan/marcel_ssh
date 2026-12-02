# Marcel SSH 常驻文件管理 shell 的初始化脚本（POSIX sh）。
#
# 由 ssh/shell_fs/mod.rs 用 include_str! 嵌入：起 `sh` 后整段写入其 stdin，
# 此后每行请求 `marcel_<op> '<path>' … <id>` 由这里的函数处理。
# 回复以 NUL 分帧，`__MARCEL_FS_BEGIN__:<id>` / `__MARCEL_FS_END__:<id>` 包裹；
# stderr 统一丢弃，错误一律通过显式 E:<reason> 码返回（需要原文的用 E:<stderr>）。

export LC_ALL=C
exec 2>/dev/null

# 列目录方言：GNU find 支持 -printf 时用 find；否则用 POSIX 循环 + 批量 stat。
# 脚本开始前若已设置 marcel_lister（仅测试用：在 GNU 主机上强制验证 POSIX 回退），
# 以外部设置为准，不再探测 —— 生产路径上这个变量总为空。
if [ -z "${marcel_lister:-}" ]; then
  if find / -maxdepth 0 -printf '' >/dev/null 2>&1; then
    marcel_lister=find
  else
    marcel_lister=posix
  fi
fi

# stat 方言：GNU / busybox 用 -c，BSD 用 -f；都没有则标记 none。
marcel_stat_flavor=none
if stat -c '%s %a %Y' / >/dev/null 2>&1; then
  marcel_stat_flavor=gnu
elif stat -f '%z %Lp %m' / >/dev/null 2>&1; then
  marcel_stat_flavor=bsd
fi

# 批量 / 单文件 stat（默认 lstat，不跟随链接；`--` 保护以 - 开头的名字）。
marcel_stat_raw() {
  case "$marcel_stat_flavor" in
    gnu) stat -c '%s %a %Y' -- "$@" ;;
    bsd) stat -f '%z %Lp %m' -- "$@" ;;
  esac
}

# 跟随链接的 stat，供 marcel_stat 使用（与 SFTP metadata 语义一致）。
marcel_stat_follow() {
  case "$marcel_stat_flavor" in
    gnu) stat -L -c '%s %a %Y' -- "$1" ;;
    bsd) stat -L -f '%z %Lp %m' -- "$1" ;;
  esac
}

# 把命令 stderr 原文翻成协议错误码；识别不了的作为 E:<原文>（解析端落到 Failed）。
marcel_fail() {
  case "$1" in
    *"Permission denied"*) printf '%s\000' E:denied ;;
    *"No such file or directory"*) printf '%s\000' E:missing ;;
    *) printf 'E:%s\000' "$1" ;;
  esac
}

# 输出一条 ls 记录：ltype / ftype / size / perm / mtime / name，各以 NUL 结尾。
# ltype 取 lstat 类型（mode 的类型位用它），ftype 取跟随链接后的类型；
# 指向目录的链接因此同时是 l 与 d，悬空链接是 l 与 N。
marcel_ls_emit() {
  pfx=$1
  f=$2
  size=$3
  perm=$4
  mt=$5
  case "$f" in
    "$pfx"*) name=${f#"$pfx"} ;;
    *) name=$f ;;
  esac
  if [ -L "$f" ]; then
    ltype=l
  elif [ -d "$f" ]; then
    ltype=d
  elif [ -f "$f" ]; then
    ltype=f
  else
    ltype=o
  fi
  if [ -d "$f" ]; then
    ftype=d
  elif [ -f "$f" ]; then
    ftype=f
  elif [ -L "$f" ]; then
    ftype=N
  else
    ftype=o
  fi
  printf '%s\000' "$ltype" "$ftype" "$size" "$perm" "$mt" "$name"
}

# 最多 256 个条目一批交给一次 stat，输出行顺序与传入条目顺序一一对应。
#
# 为什么可以按行配对：名字始终来自列举循环，从不从 stat 输出里解析；stat 只回
# 「size perm mtime」三个纯数字字段，所以即使文件名里有换行也不会让行与条目错位。
# 唯一要保证的是「行数 == 条目数」；不等说明期间有条目被删除（或 stat 出错），
# 这一批退回逐个 stat，避免把 A 的数值配给 B。
marcel_ls_batch() {
  pfx=$1
  shift
  cnt=$#
  out=$(marcel_stat_raw "$@")
  lines=$(printf '%s\n' "$out" | wc -l)
  lines=${lines##* }
  if [ "$lines" -ne "$cnt" ]; then
    for f in "$@"; do
      one=$(marcel_stat_raw "$f")
      if [ -z "$one" ]; then
        marcel_ls_emit "$pfx" "$f" 0 0 0
      else
        set -- $one
        marcel_ls_emit "$pfx" "$f" "$1" "$2" "$3"
      fi
    done
    return
  fi
  printf '%s\n' "$out" | while IFS=' ' read -r size perm mt; do
    f=$1
    shift
    marcel_ls_emit "$pfx" "$f" "$size" "$perm" "$mt"
  done
}

# POSIX 回退：shell 内建判定类型，每 256 条批量 stat。不能逐条 fork stat：
# 上万条目的目录会远超请求超时（见 spec「跨平台元数据」）。
marcel_ls_posix() {
  d=$1
  if [ "$marcel_stat_flavor" = none ]; then
    printf '%s\000' 'E:远端缺少 stat，无法列举目录'
    return
  fi
  case "$d" in
    */) p=$d ;;
    *) p=$d/ ;;
  esac
  set --
  for f in "$p".* "$p"*; do
    n=${f#"$p"}
    case "$n" in
      .|..|"") continue ;;
    esac
    if [ ! -e "$f" ] && [ ! -L "$f" ]; then continue; fi
    set -- "$@" "$f"
    if [ $# -ge 256 ]; then
      marcel_ls_batch "$p" "$@"
      set --
    fi
  done
  if [ $# -gt 0 ]; then
    marcel_ls_batch "$p" "$@"
  fi
}

marcel_ls() {
  d=$1
  id=$2
  printf '%s\000' "__MARCEL_FS_BEGIN__:$id"
  if [ ! -e "$d" ] && [ ! -L "$d" ]; then
    printf '%s\000' E:missing
  elif [ ! -d "$d" ]; then
    printf '%s\000' E:notdir
  elif [ ! -r "$d" ] || [ ! -x "$d" ]; then
    printf '%s\000' E:denied
  elif [ "$marcel_lister" = find ]; then
    # -H 只跟随「命令行上给出的」起始目录（浏览符号链接指向的目录时要用）；
    # 遍历中遇到的链接仍不跟随，%y / %Y 的类型语义不变。不少 find 版本
    # （如 findutils 4.9）对链接起始点默认返回空列表，必须显式钉住。
    find -H "$d" -mindepth 1 -maxdepth 1 -printf '%y\0%Y\0%s\0%m\0%T@\0%f\0'
  else
    marcel_ls_posix "$d"
  fi
  printf '%s\000' "__MARCEL_FS_END__:$id"
}

marcel_stat() {
  p=$1
  id=$2
  printf '%s\000' "__MARCEL_FS_BEGIN__:$id"
  if [ ! -e "$p" ] && [ ! -L "$p" ]; then
    printf '%s\000' E:missing
  elif [ "$marcel_stat_flavor" = none ]; then
    printf '%s\000' 'E:远端缺少 stat，无法读取文件信息'
  else
    out=$(marcel_stat_follow "$p")
    if [ -z "$out" ]; then
      # -L 失败：悬空链接按 missing（与 SFTP 跟随语义一致），其余按 denied。
      if [ -e "$p" ]; then
        printf '%s\000' E:denied
      else
        printf '%s\000' E:missing
      fi
    else
      if [ -L "$p" ]; then link=1; else link=0; fi
      if [ -d "$p" ]; then
        ftype=d
      elif [ -f "$p" ]; then
        ftype=f
      else
        ftype=o
      fi
      set -- $out
      printf '%s\000' "$ftype" "$link" "$1" "$2" "$3"
    fi
  fi
  printf '%s\000' "__MARCEL_FS_END__:$id"
}

marcel_mkdir() {
  p=$1
  id=$2
  printf '%s\000' "__MARCEL_FS_BEGIN__:$id"
  if [ -e "$p" ] || [ -L "$p" ]; then
    printf '%s\000' E:exists
  elif err=$(mkdir -- "$p" 2>&1); then
    printf '%s\000' OK
  else
    case "$p" in
    */*) par=${p%/*} ;;
    *) par=. ;;
    esac
    [ -z "$par" ] && par=/
    if [ ! -d "$par" ]; then
      printf '%s\000' E:missing-parent
    elif [ ! -w "$par" ]; then
      printf '%s\000' E:denied
    else
      marcel_fail "$err"
    fi
  fi
  printf '%s\000' "__MARCEL_FS_END__:$id"
}

marcel_mkdirp() {
  p=$1
  id=$2
  printf '%s\000' "__MARCEL_FS_BEGIN__:$id"
  if err=$(mkdir -p -- "$p" 2>&1); then
    printf '%s\000' OK
  else
    marcel_fail "$err"
  fi
  printf '%s\000' "__MARCEL_FS_END__:$id"
}

marcel_rename() {
  src=$1
  dst=$2
  id=$3
  printf '%s\000' "__MARCEL_FS_BEGIN__:$id"
  if [ -e "$dst" ] || [ -L "$dst" ]; then
    printf '%s\000' E:exists
  elif [ ! -e "$src" ] && [ ! -L "$src" ]; then
    printf '%s\000' E:missing
  else
    case "$src" in
    */*) src_dir=${src%/*} ;;
    *) src_dir=. ;;
    esac
    [ -z "$src_dir" ] && src_dir=/
    case "$dst" in
    */*) dst_dir=${dst%/*} ;;
    *) dst_dir=. ;;
    esac
    [ -z "$dst_dir" ] && dst_dir=/
    src_dev=
    dst_dev=
    if [ "$marcel_stat_flavor" = gnu ]; then
      src_dev=$(stat -c %d -- "$src_dir")
      dst_dev=$(stat -c %d -- "$dst_dir")
    elif [ "$marcel_stat_flavor" = bsd ]; then
      src_dev=$(stat -f %d -- "$src_dir")
      dst_dev=$(stat -f %d -- "$dst_dir")
    fi
    # 跨文件系统的 mv 实际是复制 + 删除，会占住常驻 shell 数分钟；由调用方改走
    # 独占长通道执行（见 spec「语义对齐」）。比较失败时放行，交给 mv 自己报错。
    if [ -n "$src_dev" ] && [ -n "$dst_dev" ] && [ "$src_dev" != "$dst_dev" ]; then
      printf '%s\000' E:xdev
    elif err=$(mv -- "$src" "$dst" 2>&1); then
      printf '%s\000' OK
    else
      marcel_fail "$err"
    fi
  fi
  printf '%s\000' "__MARCEL_FS_END__:$id"
}

marcel_rm() {
  p=$1
  kind=$2
  id=$3
  printf '%s\000' "__MARCEL_FS_BEGIN__:$id"
  if [ "$kind" = dir ]; then
    if err=$(rmdir -- "$p" 2>&1); then
      printf '%s\000' OK
    else
      marcel_fail "$err"
    fi
  else
    if err=$(rm -f -- "$p" 2>&1); then
      printf '%s\000' OK
    else
      marcel_fail "$err"
    fi
  fi
  printf '%s\000' "__MARCEL_FS_END__:$id"
}

marcel_home() {
  id=$1
  printf '%s\000' "__MARCEL_FS_BEGIN__:$id"
  home=$(cd && pwd -P)
  [ -n "$home" ] || home=$HOME
  printf '%s\000' "$home"
  printf '%s\000' "__MARCEL_FS_END__:$id"
}

# 协议版本固定为 42；后面是探测结果，解析端只认数字版本 + 已知取值。
printf '%s\000' "__MARCEL_FS_READY__:42:$marcel_lister:$marcel_stat_flavor"
