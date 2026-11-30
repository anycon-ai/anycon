// 管理接口的错误码（spec/hub.md § 2.4、§ 2.5）在管理页里的说法。同一个码在不同操作里意思不同：
// `account_suspended` 在这里是「被停用的账号授予不了管理员」，不是登录页的「你的账号被停用了」；
// `not_found` 对设备是「这台设备已经不在这个账号下」。先查 `admin.errors.<scope>.<code>`，再查 `admin.errors.<code>`，
// 都没有就走通用的 `describeError`。
import type { TFunction } from 'i18next'
import { ApiError } from '@/api/client'
import { describeError } from '@/lib/errors'

export type AdminErrorScope = 'device' | 'quota' | 'suspend'

/** 有专门说法的码：`admin.errors.<code>`。 */
export const ADMIN_ERROR_CODES = ['account_suspended', 'target_is_admin', 'not_found'] as const
/** 按操作区分的说法：`admin.errors.<scope>.<code>`。 */
export const ADMIN_SCOPED_ERROR_CODES: Record<AdminErrorScope, readonly string[]> = {
  device: ['not_found'],
  quota: ['bad_request'],
  suspend: ['bad_request'],
}

export function adminErrorText(e: unknown, t: TFunction, scope?: AdminErrorScope): string {
  if (e instanceof ApiError) {
    if (scope && ADMIN_SCOPED_ERROR_CODES[scope].includes(e.code)) return t(`admin.errors.${scope}.${e.code}`)
    if ((ADMIN_ERROR_CODES as readonly string[]).includes(e.code)) return t(`admin.errors.${e.code}`)
  }
  return describeError(e, t)
}
