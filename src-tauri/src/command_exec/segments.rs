//! 审批命令的语句切分：把 `a; b` 这类多命令拆成逐条，供审批弹窗编号展示。
//!
//! 只切**无条件**的语句分隔符：`;` 与顶层换行。`&&` / `||` / `|` 是条件链与管道，
//! 拆开会让用户误以为是独立命令，所以留在同一行内。引号、`$(...)`、反引号、
//! 子 shell、控制结构、heredoc 体内的分号都不切。
//!
//! 用 tree-sitter-bash（`sudo_script.rs` 同款）解析后按**字节偏移**切原始字符串，
//! 因此未被切到的部分（`&&`、管道、重定向、注释）原样保留。

use std::ops::Range;

use tree_sitter::{Node, Parser};

/// 把一段 shell 脚本切成顶层语句。
///
/// 空/全空白输入返回空 `Vec`；语法错误（`root.has_error()`）或解析不出来时整段
/// 作为一条返回——宁可少切，绝不吞内容。
pub(crate) fn split_command_segments(script: &str) -> Vec<String> {
    let trimmed = script.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_bash::LANGUAGE.into())
        .expect("bundled shell grammar");
    let Some(tree) = parser.parse(script, None) else {
        return vec![trimmed.to_string()];
    };
    let root = tree.root_node();
    if root.has_error() {
        return vec![trimmed.to_string()];
    }

    let mut splits: Vec<Range<usize>> = Vec::new();
    collect_splits(root, true, &mut splits);
    splits.sort_by_key(|r| r.start);

    let mut out = Vec::new();
    let mut cursor = 0usize;
    for range in splits {
        if range.start > cursor {
            push_segment(&mut out, &script[cursor..range.start]);
        }
        cursor = cursor.max(range.end);
    }
    if cursor < script.len() {
        push_segment(&mut out, &script[cursor..]);
    }
    out
}

/// 一段切好的文本进列表：trim、丢空段与纯注释段。
fn push_segment(out: &mut Vec<String>, slice: &str) {
    let text = slice.trim();
    if text.is_empty() || text.starts_with('#') {
        return;
    }
    out.push(text.to_string());
}

/// 收集切分点。
///
/// 只沿 `list` 节点下探：`list` 就是 `;` / `&&` / `||` / `&` 串起来的语句序列，
/// 其中只有 `;` 产生切分（`&&` / `||` 留着不动）。根节点额外把相邻顶层语句的
/// 起点记为切分点——那是换行分隔的语句。
fn collect_splits(node: Node<'_>, is_root: bool, splits: &mut Vec<Range<usize>>) {
    let mut cursor = node.walk();
    let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
    let mut seen_named = false;

    for child in children {
        if child.kind() == "comment" {
            continue;
        }
        let named = child.is_named();
        if is_root && named && seen_named {
            // 顶层相邻语句（换行分隔）：在起点做零宽切分。
            splits.push(child.start_byte()..child.start_byte());
        }
        if named {
            seen_named = true;
        }
        match child.kind() {
            ";" => splits.push(child.byte_range()),
            "list" => collect_splits(child, false, splits),
            _ => {}
        }
    }
}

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
