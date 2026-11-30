import Modal from '@/components/ui/Modal';
import Button from '@/components/ui/Button';

interface Props {
  open: boolean;
  onCancel(): void;
  onConfirm(): void;
}

/**
 * 清屏前的确认：清屏会顺便发送 Ctrl+C 取消远端未提交的输入，
 * 正在运行的命令可能因此被中断，先让用户确认。
 */
export default function ClearScreenConfirmDialog({ open, onCancel, onConfirm }: Props) {
  return (
    <Modal open={open} onClose={onCancel} title="清屏" size="sm">
      <div className="px-4 pb-4">
        <p className="text-read text-fg">
          将清空可见屏幕和回滚历史，并向远端发送
          <kbd className="mx-1 rounded border border-edge-subtle px-1 py-0.5 font-mono text-meta">
            Ctrl+C
          </kbd>
          丢弃未提交的输入。
        </p>
        <p className="mt-2 text-meta text-fg-secondary">
          如果此时有命令正在运行，它会被中断。
        </p>
        <div className="mt-4 flex justify-end gap-2">
          <Button variant="secondary" size="sm" onClick={onCancel}>
            取消
          </Button>
          <Button variant="danger" size="sm" onClick={onConfirm}>
            继续清屏
          </Button>
        </div>
      </div>
    </Modal>
  );
}
