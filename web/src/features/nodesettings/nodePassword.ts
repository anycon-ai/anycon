/**
 * 输入「已有的节点口令」的输入框的属性（和 `features/unlock/UnlockPanel.tsx` 的口令框一致）：
 * 不让浏览器的口令管理器往里填东西——它会把登录这个 hub 的凭据填进来（发给节点、还算一次错误尝试），也会提示把节点口令存成站点口令；
 * anycon 自己从不保存。设新口令的输入框不用这个，保留 `new-password`。
 */
export const nodePasswordInputProps = {
  autoComplete: 'off',
  autoCapitalize: 'off',
  autoCorrect: 'off',
  spellCheck: false,
  'data-1p-ignore': true,
  'data-lpignore': 'true',
} as const
