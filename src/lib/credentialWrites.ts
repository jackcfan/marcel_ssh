import * as tauri from './tauri';
import type { CredentialPlan } from './connectionFormModel';
import type { CredentialRefKind } from './types';

/** kind → 写密钥链。空值不会进来（由 `planCredentialWrites` 过滤）。 */
const SAVE: Record<CredentialRefKind, (id: string, value: string) => Promise<void>> = {
  loginPassword: (id, value) => tauri.savePassword(id, value),
  keyPassphrase: (id, value) => tauri.savePassphrase(id, value),
  jumpPassword: (id, value) => tauri.saveJumpPassword(id, value),
  jumpPassphrase: (id, value) => tauri.saveJumpPassphrase(id, value),
  bastionPassword: (id, value) => tauri.saveBastionPassword(id, value),
  bastionOtpSeed: (id, value) => tauri.saveBastionOtpSeed(id, value),
};

/** kind → 删密钥链（本来就没有也算成功）。 */
const DELETE: Record<CredentialRefKind, (id: string) => Promise<void>> = {
  loginPassword: (id) => tauri.deletePassword(id),
  keyPassphrase: (id) => tauri.deletePassphrase(id),
  jumpPassword: (id) => tauri.deleteJumpPassword(id),
  jumpPassphrase: (id) => tauri.deleteJumpPassphrase(id),
  bastionPassword: (id) => tauri.deleteBastionPassword(id),
  bastionOtpSeed: (id) => tauri.deleteBastionOtpSeed(id),
};

/** 按计划写/删密钥链；失败原样抛给调用方转成用户提示。 */
export async function applyCredentialPlan(
  connectionId: string,
  plan: Pick<CredentialPlan, 'writes' | 'deletes'>,
): Promise<void> {
  for (const { kind, value } of plan.writes) {
    await SAVE[kind](connectionId, value);
  }
  for (const kind of plan.deletes) {
    await DELETE[kind](connectionId);
  }
}
