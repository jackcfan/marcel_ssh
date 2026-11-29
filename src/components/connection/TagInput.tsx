import { useState } from 'react';
import { X } from 'lucide-react';

interface Props {
  /** 已确认的标签（去重、去空串）。 */
  value: string[];
  onChange: (tags: string[]) => void;
}

/**
 * 标签 chip 输入：回车添加、点 × 删除、失焦收尾。
 * 只做「怎么录入」，去空白去空串的落盘归一由 `buildSavedConnection` 负责。
 */
export default function TagInput({ value, onChange }: Props) {
  const [draft, setDraft] = useState('');

  const add = () => {
    const tag = draft.trim();
    if (tag && !value.includes(tag)) {
      onChange([...value, tag]);
    }
    setDraft('');
  };

  const remove = (tag: string) => {
    onChange(value.filter((t) => t !== tag));
  };

  return (
    <div>
      <label className="block text-meta font-medium text-fg-secondary mb-1">
        标签（可选）
      </label>
      <div className="flex flex-wrap items-center gap-2 rounded-xl border border-field-edge px-3 py-2">
        {value.map((tag) => (
          <span
            key={tag}
            className="inline-flex items-center gap-1 rounded-lg bg-state-soft px-2 py-0.5 text-meta text-fg"
          >
            {tag}
            <button
              type="button"
              onClick={() => remove(tag)}
              className="text-fg-tertiary hover:text-fg"
              aria-label={`删除标签 ${tag}`}
            >
              <X className="h-3 w-3" />
            </button>
          </span>
        ))}
        <input
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter') {
              e.preventDefault();
              add();
            }
          }}
          onBlur={add}
          placeholder={value.length === 0 ? '输入后回车添加，如「生产」' : ''}
          className="min-w-24 flex-1 bg-transparent text-body text-fg outline-none placeholder:text-fg-tertiary"
        />
      </div>
    </div>
  );
}
