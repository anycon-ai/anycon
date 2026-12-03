import { ChevronDown, Languages } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { usePrefs, type LanguagePref } from '@/stores/prefs'
import { Menu, MenuContent, MenuRadioGroup, MenuRadioItem, MenuTrigger } from '@/ui/Menu'

/** 语言名用它自己的语言写，标上 lang，读屏按那种语言读（和外观设置里的一样）。 */
const NAMES = { en: 'English', zh: '中文' } as const

const isLanguagePref = (v: string): v is LanguagePref => v === 'auto' || v === 'en' || v === 'zh'

/**
 * 还没登录的页面上的语言切换（spec/web.md § 4.1）：和外观设置里的「语言」是同一个偏好（按浏览器存在 localStorage），
 * 由 `ThemeEffects` 应用。按钮上写的是当前实际用的语言，选「自动」时也是。
 */
export function LanguageMenu() {
  const { t, i18n } = useTranslation()
  const pref = usePrefs((s) => s.language)
  const setPrefs = usePrefs((s) => s.set)
  const current = i18n.resolvedLanguage === 'zh' ? 'zh' : 'en'
  return (
    <Menu>
      <MenuTrigger asChild>
        <button type="button" className="inline-flex items-center gap-1.5 text-xs text-fg-subtle hover:text-fg hover:underline" aria-label={`${t('appearance.language')}: ${NAMES[current]}`} data-testid="language-menu">
          <Languages className="size-3.5" aria-hidden />
          <span lang={current}>{NAMES[current]}</span>
          <ChevronDown className="size-3 opacity-60" aria-hidden />
        </button>
      </MenuTrigger>
      <MenuContent align="center" className="min-w-40">
        <MenuRadioGroup
          value={pref}
          onValueChange={(v) => {
            if (isLanguagePref(v)) setPrefs({ language: v })
          }}
        >
          <MenuRadioItem value="auto" testId="language-auto">
            {t('appearance.auto')}
          </MenuRadioItem>
          <MenuRadioItem value="en" testId="language-en">
            <span lang="en">{NAMES.en}</span>
          </MenuRadioItem>
          <MenuRadioItem value="zh" testId="language-zh">
            <span lang="zh">{NAMES.zh}</span>
          </MenuRadioItem>
        </MenuRadioGroup>
      </MenuContent>
    </Menu>
  )
}
