import { useEffect, useState } from 'react';
import type { EnvironmentVariable } from '@/lib/types';
import * as tauri from '@/lib/tauri';
import Button from '@/components/ui/Button';
import Input from '@/components/ui/Input';
import Modal from '@/components/ui/Modal';
import Toggle from '@/components/ui/Toggle';
import { Card } from './helpers';
import { useSettingsActions } from './SettingsActionsContext';

/**
 * 环境变量管理：键 / 是否加密 / 值 / 备注，以表格展现。
 * 新建 / 修改走同一个弹窗编辑器。
 *
 * - 非加密值明文存 settings.json（随跨设备同步走）；
 * - 加密值只在钥匙串（本机，不同步），设置里只留「是否加密」标志，值不回显、只能覆盖写。
 */
export function EnvironmentVariablesSection() {
  const { settings, update } = useSettingsActions();
  const vars = settings.environmentVariables ?? [];

  // 弹窗状态：`index` 非空 = 修改；否则 = 新建。
  const [editorOpen, setEditorOpen] = useState(false);
  const [editingIndex, setEditingIndex] = useState<number | null>(null);

  /**
   * 每个加密变量在本机钥匙串里有没有值。
   *
   * 「加密」只是标志，值可能因为跨设备同步后还没在这台设备填过而不存在——此时表格
   * 应显示空，而不是星号。只问有无（`has_env_var_value`），值本身永远不回传前端。
   */
  const [hasSecretValue, setHasSecretValue] = useState<Record<string, boolean>>({});
  /** 保存 / 删除后自增，强制重新问一遍上面那张表。 */
  const [presenceRevision, setPresenceRevision] = useState(0);

  const encryptedKeysSignature = vars
    .filter((v) => v.encrypted && v.key)
    .map((v) => v.key)
    .join('\u0000');

  useEffect(() => {
    const keys = encryptedKeysSignature ? encryptedKeysSignature.split('\u0000') : [];
    if (keys.length === 0) {
      setHasSecretValue({});
      return;
    }
    let cancelled = false;
    void (async () => {
      const entries = await Promise.all(
        keys.map(
          async (key) =>
            [key, await tauri.hasEnvVarValue(key).catch(() => false)] as const,
        ),
      );
      if (!cancelled) setHasSecretValue(Object.fromEntries(entries));
    })();
    return () => {
      cancelled = true;
    };
  }, [encryptedKeysSignature, presenceRevision]);

  const write = (next: EnvironmentVariable[]) => update({ environmentVariables: next });

  const openCreate = () => {
    setEditingIndex(null);
    setEditorOpen(true);
  };

  const openEdit = (index: number) => {
    setEditingIndex(index);
    setEditorOpen(true);
  };

  const remove = async (v: EnvironmentVariable) => {
    if (v.encrypted && v.key) {
      await tauri.deleteEnvVarValue(v.key).catch(() => {});
    }
    write(vars.filter((x) => x.key !== v.key));
    setPresenceRevision((n) => n + 1);
  };

  const save = async (draft: EnvironmentVariable, secretValue: string) => {
    const prev = editingIndex != null ? vars[editingIndex] : undefined;
    // 加密变量的 key 改过 → 旧钥匙链条目作废，删掉。
    if (prev?.encrypted && prev.key && prev.key !== draft.key) {
      await tauri.deleteEnvVarValue(prev.key).catch(() => {});
    }
    // 加密值只写不回显：填了才覆盖钥匙串里的旧值。
    if (draft.encrypted && draft.key && secretValue) {
      await tauri.saveEnvVarValue(draft.key, secretValue).catch(() => {});
    }

    if (prev) {
      write(vars.map((v, i) => (i === editingIndex ? draft : v)));
    } else {
      write([...vars, draft]);
    }
    setEditorOpen(false);
    setEditingIndex(null);
    // 这次可能刚写 / 删了钥匙串里的值：重新问一遍，表格才能准确显示星号或空。
    setPresenceRevision((n) => n + 1);
  };

  return (
    <Card
      id="settings-environment-variables"
      title="环境变量"
      description="连接里可用 ${key} 引用的键值；加密值只存本机、不随跨设备同步"
    >
      {vars.length === 0 ? (
        <p className="text-meta text-fg-tertiary">还没有环境变量，点「新建环境变量」创建一个。</p>
      ) : (
        <table className="w-full border-collapse text-body">
          <thead>
            <tr className="text-left text-meta text-fg-secondary border-b border-edge-subtle">
              <th className="px-3 py-2.5 font-semibold">键</th>
              <th className="px-3 py-2.5 font-semibold">值</th>
              <th className="px-3 py-2.5 font-semibold">加密</th>
              <th className="px-3 py-2.5 font-semibold">备注</th>
              <th className="px-3 py-2.5 font-semibold">操作</th>
            </tr>
          </thead>
          <tbody>
            {vars.map((v, i) => (
              <tr key={i} className="border-b border-edge-subtle">
                <td className="px-3 py-2.5 font-mono text-fg break-all">{v.key}</td>
                <td className="px-3 py-2.5 text-fg-secondary break-all">
                  {v.encrypted
                    ? hasSecretValue[v.key]
                      ? '********'
                      : ''
                    : (v.value ?? '')}
                </td>
                <td className="px-3 py-2.5 text-fg-secondary">{v.encrypted ? '是' : '否'}</td>
                <td className="px-3 py-2.5 text-fg-secondary break-all">{v.remark ?? ''}</td>
                <td className="px-3 py-2.5">
                  <div className="flex items-center gap-2">
                    <Button variant="secondary" size="sm" onClick={() => openEdit(i)}>
                      修改
                    </Button>
                    <Button variant="ghost" size="sm" onClick={() => remove(v)}>
                      删除
                    </Button>
                  </div>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}

      <Button variant="secondary" onClick={openCreate}>
        新建环境变量
      </Button>

      <Modal
        open={editorOpen}
        onClose={() => {
          setEditorOpen(false);
          setEditingIndex(null);
        }}
        title={editingIndex != null ? '修改环境变量' : '新建环境变量'}
        size="sm"
      >
        <EnvironmentVariableEditor
          initial={
            editingIndex != null
              ? vars[editingIndex]
              : { key: '', encrypted: false, value: '', remark: '' }
          }
          onSave={save}
          onCancel={() => {
            setEditorOpen(false);
            setEditingIndex(null);
          }}
        />
      </Modal>
    </Card>
  );
}

function EnvironmentVariableEditor({
  initial,
  onSave,
  onCancel,
}: {
  initial: EnvironmentVariable;
  onSave: (draft: EnvironmentVariable, secretValue: string) => void;
  onCancel: () => void;
}) {
  const [key, setKey] = useState(initial.key);
  const [encrypted, setEncrypted] = useState(initial.encrypted);
  const [value, setValue] = useState(initial.value ?? '');
  const [remark, setRemark] = useState(initial.remark ?? '');
  const [secret, setSecret] = useState('');

  const save = () => {
    onSave(
      {
        key: key.trim(),
        encrypted,
        value: encrypted ? undefined : value,
        remark: remark.trim() || undefined,
      },
      secret,
    );
  };

  return (
    <div className="px-4 pb-4 pt-1 space-y-4">
      <Input
        label="键"
        value={key}
        onChange={(e) => setKey(e.target.value)}
        placeholder="db_password"
      />
      <div className="flex items-center gap-2">
        <Toggle checked={encrypted} onChange={setEncrypted} />
        <span className="text-meta text-fg-secondary">加密（值不同步，本机专用）</span>
      </div>
      {encrypted ? (
        <Input
          label="值（只写不回显）"
          type="password"
          value={secret}
          onChange={(e) => setSecret(e.target.value)}
          placeholder="留空则保持不变"
          autoComplete="new-password"
        />
      ) : (
        <Input
          label="值"
          value={value}
          onChange={(e) => setValue(e.target.value)}
          placeholder="明文值，随同步走"
        />
      )}
      <Input
        label="备注（可选）"
        value={remark}
        onChange={(e) => setRemark(e.target.value)}
        placeholder="如「生产库密码」"
      />
      <div className="flex justify-end gap-2 pt-2">
        <Button variant="ghost" onClick={onCancel}>
          取消
        </Button>
        <Button variant="primary" onClick={save}>
          保存
        </Button>
      </div>
    </div>
  );
}
