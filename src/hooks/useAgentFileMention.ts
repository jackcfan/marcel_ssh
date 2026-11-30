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
import type { SftpFileEntry } from '@/lib/types';
import { getErrorMessage } from '@/lib/errors';
import {
  buildMentionInsertion,
  extractMentionToken,
  filterMentionEntries,
  resolveMentionTarget,
} from '@/lib/fileMention';
import { lookupRememberedPath } from '@/lib/fileManagerPathMemory';
import { loadRemoteHomeDir, remoteDirCache } from '@/lib/remoteDirCache';
import { useAgentDraftStore } from '@/stores/agentDraftStore';
import { useFileNavStore } from '@/stores/fileNavStore';
import { useSettingsStore } from '@/stores/settingsStore';

/**
 * Agent 输入框 `@` 路径补全的状态机：把草稿文本、光标、远端目录缓存和键盘交互
 * 串在一起。补全对象是**当前 SSH 会话的远端 POSIX 路径**，列举走 `remoteDirCache`。
 */
export interface AgentFileMentionApi {
  open: boolean;
  dir: string | null;
  entries: SftpFileEntry[];
  activeIndex: number;
  error: string | null;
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
  connectionKey: string | null;
  canInteract: boolean;
  inputRef: RefObject<HTMLTextAreaElement>;
  setInput: (text: string) => void;
}

interface MentionListing {
  sessionId: string;
  dir: string;
  entries: SftpFileEntry[];
  error: string | null;
  loading: boolean;
}

export function useAgentFileMention({
  draftKey,
  sessionId,
  connectionKey,
  canInteract,
  inputRef,
  setInput,
}: UseAgentFileMentionArgs): AgentFileMentionApi {
  const text = useAgentDraftStore((s) => s.drafts[draftKey]?.text ?? '');
  const viewingDir = useFileNavStore((s) =>
    sessionId ? s.viewingDir[sessionId] : undefined,
  );
  // 旧版目录记忆只读一次即可，不进订阅：设置变化不该让补全状态重建。
  // 按 connectionKey 缓存，避免每次渲染（每敲一个键）都同步读 localStorage。
  const remembered = useMemo(
    () => lookupRememberedPath(connectionKey, useSettingsStore.getState().settings),
    [connectionKey],
  );

  const [caret, setCaret] = useState(() => text.length);
  // 家目录按会话记忆；切换会话后旧结果因 sessionId 不匹配而失效。
  const [home, setHome] = useState<{ sessionId: string; dir: string | null } | null>(
    null,
  );
  const [listing, setListing] = useState<MentionListing | null>(null);
  const [activeIndex, setActiveIndex] = useState(0);
  /** 被 Esc 关闭的 token 签名（`start:end:text`），只对同一个 token 生效。 */
  const [dismissed, setDismissed] = useState<string | null>(null);
  /** 补全后要写回 textarea 的光标位置；为 null 表示没有待处理。 */
  const [pendingCaret, setPendingCaret] = useState<number | null>(null);
  /** 异步列举的序号守卫：切会话 / 换目录后旧结果不得渲染。 */
  const seqRef = useRef(0);

  const homeDir = sessionId !== null && home?.sessionId === sessionId ? home.dir : null;
  const homeReady = sessionId !== null && home?.sessionId === sessionId;
  const baseDir = viewingDir ?? remembered ?? homeDir ?? '/';
  /** 既没有浏览目录/记忆目录、家目录又还没解析时，先不列举，避免先闪一下根目录。 */
  const baseReady = !!viewingDir || remembered !== null || homeReady;

  const token = useMemo(() => extractMentionToken(text, caret), [text, caret]);
  const target = useMemo(
    () => (token ? resolveMentionTarget(token.typed, baseDir, homeDir) : null),
    [token, baseDir, homeDir],
  );
  const targetDir = target?.dir ?? null;

  // 只有与当前请求（会话 + 目录）匹配的 listing 才允许渲染。
  const currentListing =
    listing && listing.sessionId === sessionId && listing.dir === targetDir
      ? listing
      : null;
  const error = currentListing?.error ?? null;
  const loading = currentListing?.loading ?? false;
  const entries = useMemo(
    () =>
      target
        ? filterMentionEntries(currentListing?.entries ?? [], target.prefix)
        : [],
    [currentListing, target],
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
    !loading &&
    dismissed !== tokenSignature &&
    (entries.length > 0 || error !== null);

  // 解析家目录：每个会话一次，切换会话时旧结果通过 sessionId 比较自然失效。
  useEffect(() => {
    if (!sessionId || !canInteract) return;
    let active = true;
    void loadRemoteHomeDir(sessionId).then((dir) => {
      if (!active) return;
      setHome({ sessionId, dir });
    });
    return () => {
      active = false;
    };
  }, [sessionId, canInteract]);

  // 列举目标目录：序号守卫保证切会话/换目录后的迟到结果被丢弃。
  useEffect(() => {
    const seq = ++seqRef.current;
    if (!canInteract || !sessionId || targetDir === null || !baseReady) {
      setListing(null);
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
  }, [canInteract, sessionId, targetDir, baseReady]);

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
      if (!token) return false;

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
          return false;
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
      entries,
      open,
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
    onDraftChange,
    syncCaret,
    handleKeyDown,
    pick,
    setActiveIndex,
  };
}
