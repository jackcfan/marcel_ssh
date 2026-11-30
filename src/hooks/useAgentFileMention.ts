import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type RefObject,
} from 'react';
import type { RemotePathEntry } from '@/lib/types';
import { getErrorMessage } from '@/lib/errors';
import {
  buildMentionInsertion,
  extractMentionToken,
  filterMentionEntries,
  resolveMentionTarget,
} from '@/lib/fileMention';
import { remoteDirCache } from '@/lib/remoteDirCache';
import { useAgentDraftStore } from '@/stores/agentDraftStore';

/**
 * Agent 输入框 `@` 路径补全的状态机：把草稿文本、光标、远端目录缓存和键盘交互
 * 串在一起。补全对象是**当前 SSH 会话从根目录开始的绝对 POSIX 路径**，列举走
 * `remoteDirCache`（按 shell 视角列举，不走 SFTP——SFTP 可能被 chroot，根与 shell 不一致）；
 * 相对路径与家目录不参与补全（agent 没有工作目录概念）。
 */
export interface AgentFileMentionApi {
  open: boolean;
  dir: string | null;
  entries: RemotePathEntry[];
  activeIndex: number;
  error: string | null;
  /** 正在列举当前目录：面板保持打开并显示加载态，不先收起再弹出。 */
  loading: boolean;
  /** 输入区每次内容/光标变化后回调（`caret` 为光标前的位置）。 */
  onDraftChange: (value: string, caret: number) => void;
  /** 选中 / 点击 / 按键后重新读取 textarea 的真实光标。 */
  syncCaret: () => void;
  /** 返回 true 表示已消费该按键，宿主应 `preventDefault` 且不再走发送逻辑。 */
  handleKeyDown: (e: KeyboardEvent<HTMLTextAreaElement>) => boolean;
  pick: (index: number) => void;
  setActiveIndex: (index: number) => void;
}

interface UseAgentFileMentionArgs {
  draftKey: string;
  sessionId: string | null;
  canInteract: boolean;
  inputRef: RefObject<HTMLTextAreaElement>;
  setInput: (text: string) => void;
}

interface MentionListing {
  sessionId: string;
  dir: string;
  entries: RemotePathEntry[];
  error: string | null;
  loading: boolean;
}

export function useAgentFileMention({
  draftKey,
  sessionId,
  canInteract,
  inputRef,
  setInput,
}: UseAgentFileMentionArgs): AgentFileMentionApi {
  const text = useAgentDraftStore((s) => s.drafts[draftKey]?.text ?? '');

  const [caret, setCaret] = useState(() => text.length);
  const [listing, setListing] = useState<MentionListing | null>(null);
  const [activeIndex, setActiveIndex] = useState(0);
  /** 被 Esc 关闭的 token 签名（`start:end:caret:text`），只对同一个 token 生效。 */
  const [dismissed, setDismissed] = useState<string | null>(null);
  /** 补全后要写回 textarea 的光标位置；为 null 表示没有待处理。 */
  const [pendingCaret, setPendingCaret] = useState<number | null>(null);
  /** 异步列举的序号守卫：切会话 / 换目录后旧结果不得渲染。 */
  const seqRef = useRef(0);

  const token = useMemo(() => extractMentionToken(text, caret), [text, caret]);
  const target = useMemo(
    () => (token ? resolveMentionTarget(token.typed) : null),
    [token],
  );
  const targetDir = target?.dir ?? null;

  // 只有与当前请求（会话 + 目录）匹配的 listing 才允许渲染。
  const currentListing =
    listing && listing.sessionId === sessionId && listing.dir === targetDir
      ? listing
      : null;
  // 缓存里已有的目录同步拿出来，避免「先加载态、下一拍才出结果」的闪烁。
  const cachedEntries = useMemo(
    () =>
      currentListing === null && canInteract && sessionId && targetDir !== null
        ? remoteDirCache.peek(sessionId, targetDir)
        : null,
    [currentListing, canInteract, sessionId, targetDir],
  );
  const error = currentListing?.error ?? null;
  // 目标目录还没有任何结果（列举 effect 尚未跑到或请求在途）都算加载中。
  const loading =
    target !== null &&
    (currentListing ? currentListing.loading : cachedEntries === null);
  const entries = useMemo(
    () =>
      target
        ? filterMentionEntries(currentListing?.entries ?? cachedEntries ?? [], target.prefix)
        : [],
    [currentListing, cachedEntries, target],
  );

  const tokenSignature = token
    ? `${token.start}:${token.end}:${caret}:${text.slice(token.start, token.end)}`
    : null;
  // token 消失后清掉 Esc 留下的 dismissed，否则之后重新输入同一个 token
  // （签名恰好相同）会一直保持关闭。这里按布尔值订阅，避免 token 对象抖动。
  const hasToken = token !== null;
  useEffect(() => {
    if (!hasToken) setDismissed(null);
  }, [hasToken]);
  const open =
    canInteract &&
    sessionId !== null &&
    target !== null &&
    dismissed !== tokenSignature &&
    (loading || entries.length > 0 || error !== null);

  // 列举目标目录：序号守卫保证切会话/换目录后的迟到结果被丢弃。
  useEffect(() => {
    const seq = ++seqRef.current;
    if (!canInteract || !sessionId || targetDir === null) {
      setListing(null);
      return;
    }
    const cached = remoteDirCache.peek(sessionId, targetDir);
    if (cached) {
      setListing({ sessionId, dir: targetDir, entries: cached, error: null, loading: false });
      return;
    }
    setListing({ sessionId, dir: targetDir, entries: [], error: null, loading: true });
    remoteDirCache.get(sessionId, targetDir).then(
      (next) => {
        if (seqRef.current !== seq) return;
        setListing({
          sessionId,
          dir: targetDir,
          entries: next,
          error: null,
          loading: false,
        });
      },
      (reason: unknown) => {
        if (seqRef.current !== seq) return;
        setListing({
          sessionId,
          dir: targetDir,
          entries: [],
          error: getErrorMessage(reason),
          loading: false,
        });
      },
    );
  }, [canInteract, sessionId, targetDir]);

  // 补全后把光标写回 textarea。受控输入框通常已由 React 提交新值；这里顺手对齐
  // 一次非受控/测试场景的 DOM 值，否则 setSelectionRange 会按旧值截断。
  useLayoutEffect(() => {
    if (pendingCaret === null) return;
    const el = inputRef.current;
    if (el) {
      if (el.value !== text) el.value = text;
      el.focus();
      el.setSelectionRange(pendingCaret, pendingCaret);
    }
    setCaret(pendingCaret);
    setPendingCaret(null);
  }, [pendingCaret, inputRef, text]);

  // 目录或前缀变化时回到第一个候选；列表收缩时把高亮夹回合法范围。
  useEffect(() => {
    setActiveIndex(0);
  }, [targetDir, target?.prefix]);

  useEffect(() => {
    setActiveIndex((index) => (index >= entries.length ? 0 : index));
  }, [entries.length]);

  const onDraftChange = useCallback((_value: string, nextCaret: number) => {
    setCaret(nextCaret);
  }, []);

  const syncCaret = useCallback(() => {
    const el = inputRef.current;
    if (!el) return;
    setCaret(el.selectionStart ?? el.value.length);
  }, [inputRef]);

  const pick = useCallback(
    (index: number) => {
      if (!token || !target) return;
      const picked = entries[index];
      if (!picked) return;
      const insertion = buildMentionInsertion(text, token, target.dir, picked);
      setInput(insertion.text);
      setPendingCaret(insertion.caret);
      setDismissed(null);
      setActiveIndex(0);
    },
    [token, target, entries, text, setInput],
  );

  const handleKeyDown = useCallback(
    (e: KeyboardEvent<HTMLTextAreaElement>): boolean => {
      // IME 组合中不处理任何键，交给输入法。
      if (e.nativeEvent.isComposing) return false;
      if (!canInteract || sessionId === null) return false;
      // 只有 `/` 开头的绝对 token 才算补全目标；`@data`、`@~` 等不消费任何按键。
      if (!token || !target) return false;

      const count = entries.length;
      switch (e.key) {
        case 'Tab':
          // 在 @ token 内始终吞掉 Tab（保持焦点），但没打开面板时不补全。
          if (open && count > 0) pick(activeIndex);
          return true;
        case 'Enter':
          // Shift+Enter 保留换行能力，不补全。
          if (e.shiftKey) return false;
          // 有候选才消费 Enter；纯错误面板或无候选时必须让发送继续。
          if (open && count > 0) {
            pick(activeIndex);
            return true;
          }
          // 加载中面板还开着：吞掉 Enter，免得把半截路径当消息发出去。
          return open && loading;
        case 'ArrowUp':
          if (!open || count === 0) return false;
          setActiveIndex((index) => (index - 1 + count) % count);
          return true;
        case 'ArrowDown':
          if (!open || count === 0) return false;
          setActiveIndex((index) => (index + 1) % count);
          return true;
        case 'Escape':
          if (open && tokenSignature !== null) {
            setDismissed(tokenSignature);
            return true;
          }
          return false;
        default:
          return false;
      }
    },
    [
      canInteract,
      sessionId,
      token,
      target,
      entries,
      open,
      loading,
      pick,
      activeIndex,
      tokenSignature,
    ],
  );

  return {
    open,
    dir: target?.dir ?? null,
    entries,
    activeIndex,
    error,
    loading,
    onDraftChange,
    syncCaret,
    handleKeyDown,
    pick,
    setActiveIndex,
  };
}
