import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
} from 'react';

export interface TabDragView {
  dragId: string | null;
  dragDx: number;
  dropBeforeId: string | null;
  slotWidth: number;
  shiftOf: (id: string) => number;
  onTabPointerDown: (e: ReactPointerEvent, id: string) => void;
  shouldSuppressClick: () => boolean;
}

interface UseTabDragReorderOptions {
  scrollerRef: RefObject<HTMLElement | null>;
  ids: string[];
  disabled?: boolean;
  onReorder: (dragId: string, beforeId: string | null) => void;
}

interface TabSlot {
  id: string;
  left: number;
  right: number;
  width: number;
}

interface DragGeometry {
  slots: TabSlot[];
  scroller: HTMLElement;
  scrollLeft: number;
}

interface PendingDrag {
  id: string;
  pointerId: number;
  startX: number;
}

/** 位移超过这个距离才算拖拽，否则仍按点击处理。 */
const DRAG_THRESHOLD = 4;
/** 指针离标签栏左右边缘多近时开始自动滚动。 */
const AUTO_SCROLL_EDGE = 24;
const AUTO_SCROLL_STEP = 12;
/** 拖拽结束后这段时间内的 click 不算点击。 */
const CLICK_SUPPRESS_MS = 250;

/**
 * 标签栏横向拖拽排序（pointer 事件实现，不用 HTML5 拖放：
 * Windows 下 Tauri 会在原生层截走 HTML5 拖放）。
 */
export function useTabDragReorder({
  scrollerRef,
  ids,
  disabled = false,
  onReorder,
}: UseTabDragReorderOptions): TabDragView {
  const [dragId, setDragId] = useState<string | null>(null);
  const [dragDx, setDragDx] = useState(0);
  const [dropBeforeId, setDropBeforeId] = useState<string | null>(null);
  const [slotWidth, setSlotWidth] = useState(0);

  const pendingRef = useRef<PendingDrag | null>(null);
  const dragIdRef = useRef<string | null>(null);
  const dropBeforeRef = useRef<string | null>(null);
  const geometryRef = useRef<DragGeometry | null>(null);
  const lastXRef = useRef(0);
  const suppressUntilRef = useRef(0);
  const rafRef = useRef<number | null>(null);
  const cleanupRef = useRef<(() => void) | null>(null);

  const clearFrame = () => {
    if (rafRef.current !== null) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
  };

  const cleanup = useCallback(() => {
    cleanupRef.current?.();
    cleanupRef.current = null;
    clearFrame();
    document.body.style.userSelect = '';
    pendingRef.current = null;
    dragIdRef.current = null;
    dropBeforeRef.current = null;
    geometryRef.current = null;
    setDragId(null);
    setDragDx(0);
    setDropBeforeId(null);
    setSlotWidth(0);
  }, []);

  // 拖拽中组件被卸载时，window 监听和自动滚动必须一起收掉。
  useEffect(() => cleanup, [cleanup]);

  const startAutoScroll = () => {
    const tick = () => {
      const geometry = geometryRef.current;
      if (!geometry || dragIdRef.current === null) {
        rafRef.current = null;
        return;
      }

      const { scroller } = geometry;
      const bounds = scroller.getBoundingClientRect();
      let delta = 0;
      if (lastXRef.current < bounds.left + AUTO_SCROLL_EDGE) delta = -AUTO_SCROLL_STEP;
      else if (lastXRef.current > bounds.right - AUTO_SCROLL_EDGE) delta = AUTO_SCROLL_STEP;

      if (delta !== 0 && scroller.scrollWidth > scroller.clientWidth) {
        scroller.scrollLeft += delta;
      }
      rafRef.current = requestAnimationFrame(tick);
    };
    rafRef.current = requestAnimationFrame(tick);
  };

  /** 指针落在哪个标签之前；null = 所有标签之后。 */
  const resolveDropBefore = (clientX: number): string | null => {
    const geometry = geometryRef.current;
    if (!geometry) return null;

    const x = clientX + (geometry.scroller.scrollLeft - geometry.scrollLeft);
    const others = geometry.slots.filter((slot) => slot.id !== dragIdRef.current);
    return others.find((slot) => x < (slot.left + slot.right) / 2)?.id ?? null;
  };

  const onTabPointerDown = (e: ReactPointerEvent, id: string) => {
    if (disabled || e.button !== 0) return;
    if ((e.target as HTMLElement).closest('button, input')) return;
    if (pendingRef.current || dragIdRef.current) return;

    pendingRef.current = { id, pointerId: e.pointerId, startX: e.clientX };
    // 指针捕获保证在窗口外松手也能收到 pointerup；不支持的环境（如 jsdom）靠
    // window 监听和失焦兜底。
    try {
      (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
    } catch {
      // ignore
    }

    const onPointerMove = (event: PointerEvent) => {
      const pending = pendingRef.current;
      if (!pending) return;

      if (dragIdRef.current === null) {
        if (Math.abs(event.clientX - pending.startX) < DRAG_THRESHOLD) return;

        const scroller = scrollerRef.current;
        if (!scroller) return;

        const elements = [
          ...scroller.querySelectorAll<HTMLElement>('[data-tab-id]'),
        ];
        const slots = elements.map((element) => {
          const bounds = element.getBoundingClientRect();
          return {
            id: element.dataset.tabId!,
            left: bounds.left,
            right: bounds.right,
            width: bounds.width,
          };
        });
        const dragged = slots.find((slot) => slot.id === pending.id);
        const parent = elements[0]?.parentElement;
        const gap = parent
          ? Number.parseFloat(getComputedStyle(parent).columnGap)
          : Number.NaN;

        setSlotWidth((dragged?.width ?? 0) + (Number.isFinite(gap) ? gap : 2));
        geometryRef.current = { slots, scroller, scrollLeft: scroller.scrollLeft };
        dragIdRef.current = pending.id;
        setDragId(pending.id);
        document.body.style.userSelect = 'none';
        startAutoScroll();
      }

      lastXRef.current = event.clientX;
      setDragDx(event.clientX - pending.startX);

      const before = resolveDropBefore(event.clientX);
      if (before !== dropBeforeRef.current) {
        dropBeforeRef.current = before;
        setDropBeforeId(before);
      }
    };

    const onPointerUp = () => {
      if (!pendingRef.current) return;
      if (dragIdRef.current) {
        onReorder(dragIdRef.current, dropBeforeRef.current);
        suppressUntilRef.current = Date.now() + CLICK_SUPPRESS_MS;
      }
      cleanup();
    };

    const onPointerCancel = () => cleanup();
    /** 窗口失焦或捕获丢失时指针可能永远不会再回来：取消，而不是等下一次误提交。 */
    const onAbort = () => cleanup();

    const removeListeners = () => {
      window.removeEventListener('pointermove', onPointerMove);
      window.removeEventListener('pointerup', onPointerUp);
      window.removeEventListener('pointercancel', onPointerCancel);
      window.removeEventListener('blur', onAbort);
      window.removeEventListener('lostpointercapture', onAbort, true);
    };
    cleanupRef.current = removeListeners;
    window.addEventListener('pointermove', onPointerMove);
    window.addEventListener('pointerup', onPointerUp);
    window.addEventListener('pointercancel', onPointerCancel);
    window.addEventListener('blur', onAbort);
    window.addEventListener('lostpointercapture', onAbort, true);
  };

  const shiftOf = (id: string): number => {
    const dragged = dragIdRef.current;
    if (!dragged || id === dragged) return 0;

    const origin = ids.indexOf(dragged);
    const insert = dropBeforeId ? ids.indexOf(dropBeforeId) : ids.length;
    const index = ids.indexOf(id);
    if (origin === -1 || insert === -1 || index === -1) return 0;

    let shift = 0;
    if (index > origin) shift -= slotWidth;
    if (index >= insert) shift += slotWidth;
    return shift;
  };

  return {
    dragId,
    dragDx,
    dropBeforeId,
    slotWidth,
    shiftOf,
    onTabPointerDown,
    shouldSuppressClick: () => Date.now() < suppressUntilRef.current,
  };
}
