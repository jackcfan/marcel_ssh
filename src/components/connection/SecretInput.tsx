import { useState } from 'react';
import Button from '@/components/ui/Button';
import type { StoredSecretShape } from '@/lib/tauri';

interface Props {
  label: string;
  /** 本次编辑的新值；空串 = 保持已保存的那份不动。 */
  value: string;
  onChange: (value: string) => void;
  /** 已保存凭证的形态（`none` = 没存过）。 */
  stored?: StoredSecretShape;
  /** `${变量}` 引用的原文（如 `${prod_password}`）：直接显示变量名，不打码。 */
  envRef?: string;
  placeholder?: string;
  error?: string;
  autoComplete?: string;
  /** 已保存时是否给出「清除」入口。 */
  onClear?: () => void;
}

/**
 * 密码类输入框：已保存时回显固定掩码，没保存时留空，一眼能看出录没录。
 *
 * - 普通已保存值回显 `********`；
 * - 保存的是 `${变量}` 环境变量引用时直接回显引用原文（`${prod_password}`），
 *   不藏变量名——它本身不是秘密，藏起来反而看不出引用了哪个变量；
 * - 聚焦后掩码消失（输入值本来就是空），直接打字即可覆盖；失焦且没输入时掩码回来。
 *
 * 不把掩码放进 `value` 里：那样退格 / 追加一个字符会把掩码当成新密码的一部分。
 */
export default function SecretInput({
  label,
  value,
  onChange,
  stored = 'none',
  envRef,
  placeholder,
  error,
  autoComplete = 'new-password',
  onClear,
}: Props) {
  const [focused, setFocused] = useState(false);
  // 引用原文拿得到就显示它；拿不到（如迁移前的旧数据）才退回打码占位。
  const mask = stored === 'env' ? envRef?.trim() || '${********}' : '********';
  const masked = stored !== 'none' && !value && !focused;
  const display = masked ? mask : value;

  return (
    <div>
      <label className="block text-meta font-medium text-fg-secondary mb-1.5">
        {label}
      </label>
      <div className="flex items-center gap-2">
        <input
          type={masked ? 'text' : 'password'}
          value={display}
          onChange={(e) => {
            // 没聚焦时输入框显示的是掩码；只有聚焦后才会出现真正的输入事件。
            // 万一有非用户触发的 input 事件把掩码原样送进来，别把它当成新密码。
            if (!focused && e.target.value === mask) return;
            onChange(e.target.value);
          }}
          onFocus={() => setFocused(true)}
          onBlur={() => setFocused(false)}
          placeholder={placeholder}
          autoComplete={autoComplete}
          aria-invalid={error ? true : undefined}
          className="field w-full min-w-0 h-9 rounded-lg px-3 text-body text-fg"
        />
        {stored !== 'none' && onClear && (
          <Button variant="ghost" size="sm" onClick={onClear}>
            清除
          </Button>
        )}
      </div>
      {error && <p className="mt-1.5 text-meta text-red-400">{error}</p>}
    </div>
  );
}
