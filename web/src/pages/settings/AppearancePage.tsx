import { useTranslation } from 'react-i18next'
import { canVibrate, playChime, vibrateOnce } from '@/features/session/feedback'
import { zoomPlatform } from '@/lib/zoom'
import { usePrefs, type EnterBehavior, type FontSize, type LanguagePref, type ThemePref, type ThinkingDisplay, type ToolStepsDisplay } from '@/stores/prefs'
import { PalettePicker } from '@/themes/PalettePicker'
import { Card, Segmented, Switch } from '@/ui/Misc'

function Row({ label, hint, children }: { label: string; hint?: string; children: React.ReactNode }) {
  return (
    <div className="flex flex-col gap-2 px-4 py-3 @lg:flex-row @lg:items-center @lg:justify-between @lg:gap-6">
      <div className="min-w-0">
        <p className="text-sm font-medium">{label}</p>
        {hint ? <p className="text-xs text-fg-muted">{hint}</p> : null}
      </div>
      <div className="min-w-0 @lg:shrink-0">{children}</div>
    </div>
  )
}

/** 开关行：整行是一个 `<label>`，点文字也能切换，不只是右边那个小开关。开关在各种宽度下都靠右。 */
function SwitchRow({ label, hint, checked, onCheckedChange, testId }: { label: string; hint?: string; checked: boolean; onCheckedChange: (v: boolean) => void; testId?: string }) {
  return (
    <label className="flex cursor-pointer items-center justify-between gap-4 px-4 py-3 sm:gap-6" data-testid={testId ? `${testId}-row` : undefined}>
      <span className="min-w-0">
        <span className="block text-sm font-medium">{label}</span>
        {hint ? <span className="block text-xs text-fg-muted">{hint}</span> : null}
      </span>
      <Switch label={label} checked={checked} onCheckedChange={onCheckedChange} testId={testId} />
    </label>
  )
}

export function AppearancePage() {
  const { t } = useTranslation()
  const p = usePrefs()
  // 只有手机系统有「页面缩放」这回事，桌面上不显示
  const zoom = zoomPlatform()
  // 震动只有 Android 上真的有用（iOS Safari 没有这个 API，桌面没有马达），别的平台不给一个点了没反应的开关
  const vibrate = canVibrate()
  return (
    <div className="space-y-4">
      <h1 className="text-xl font-semibold">{t('settings.appearance')}</h1>
      <Card className="@container divide-y divide-border" testId="appearance">
        <Row label={t('appearance.theme')}>
          <Segmented<ThemePref>
            ariaLabel={t('appearance.theme')}
            itemClassName="@max-[15rem]:px-1"
            value={p.theme}
            onChange={(v) => p.set({ theme: v })}
            options={[
              { value: 'system', label: t('appearance.system'), testId: 'theme-system' },
              { value: 'light', label: t('appearance.light'), testId: 'theme-light' },
              { value: 'dark', label: t('appearance.dark'), testId: 'theme-dark' },
            ]}
          />
        </Row>
        <PalettePicker value={p.palette} onChange={(palette) => p.set({ palette })} />
        <Row label={t('appearance.language')}>
          <Segmented<LanguagePref>
            ariaLabel={t('appearance.language')}
            value={p.language}
            onChange={(v) => p.set({ language: v })}
            options={[
              { value: 'auto', label: t('appearance.auto') },
              // 语言名用它自己的语言写，标上 lang，读屏按那种语言读
              { value: 'en', label: <span lang="en">English</span>, testId: 'lang-en' },
              { value: 'zh', label: <span lang="zh">中文</span>, testId: 'lang-zh' },
            ]}
          />
        </Row>
        <Row label={t('appearance.fontSize')}>
          <Segmented<FontSize>
            ariaLabel={t('appearance.fontSize')}
            value={p.fontSize}
            onChange={(v) => p.set({ fontSize: v })}
            options={[
              { value: 'sm', label: t('appearance.small') },
              { value: 'md', label: t('appearance.medium') },
              { value: 'lg', label: t('appearance.large') },
            ]}
          />
        </Row>
        <SwitchRow label={t('appearance.compact')} hint={t('appearance.compactHint')} checked={p.compact} onCheckedChange={(v) => p.set({ compact: v })} testId="compact-switch" />
        <SwitchRow label={t('appearance.sidebarRecent')} hint={t('appearance.sidebarRecentHint')} checked={p.sidebarRecent} onCheckedChange={(v) => p.set({ sidebarRecent: v })} testId="sidebar-recent-switch" />
        <SwitchRow label={t('appearance.sidebarFoldTodo')} hint={t('appearance.sidebarFoldTodoHint')} checked={p.sidebarFoldTodo} onCheckedChange={(v) => p.set({ sidebarFoldTodo: v })} testId="sidebar-fold-todo-switch" />
        {zoom ? (
          <SwitchRow label={t('appearance.blockZoom')} hint={t(zoom === 'ios' ? 'appearance.blockZoomHintIos' : 'appearance.blockZoomHintAndroid')} checked={p.blockZoom} onCheckedChange={(v) => p.set({ blockZoom: v })} testId="block-zoom" />
        ) : null}
        <Row label={t('appearance.thinking')} hint={t('appearance.thinkingHint')}>
          <Segmented<ThinkingDisplay>
            ariaLabel={t('appearance.thinking')}
            value={p.thinkingDisplay}
            onChange={(v) => p.set({ thinkingDisplay: v })}
            options={[
              { value: 'collapsed', label: t('appearance.collapsed') },
              { value: 'expanded', label: t('appearance.expanded') },
              { value: 'hidden', label: t('appearance.hidden') },
            ]}
          />
        </Row>
        <Row label={t('appearance.toolSteps')} hint={t('appearance.toolStepsHint')}>
          <Segmented<ToolStepsDisplay>
            ariaLabel={t('appearance.toolSteps')}
            value={p.toolSteps}
            onChange={(v) => p.set({ toolSteps: v })}
            options={[
              { value: 'grouped', label: t('appearance.toolStepsGrouped') },
              { value: 'all', label: t('appearance.toolStepsAll') },
            ]}
          />
        </Row>
        <SwitchRow
          label={t('appearance.turnSound')}
          hint={t('appearance.turnSoundHint')}
          checked={p.turnSound}
          onCheckedChange={(v) => {
            p.set({ turnSound: v })
            // 打开时试听一次：也借这次点按把浏览器的音频解锁
            if (v) playChime()
          }}
          testId="turn-sound-switch"
        />
        {vibrate ? (
          <SwitchRow
            label={t('appearance.turnVibrate')}
            hint={t('appearance.turnVibrateHint')}
            checked={p.turnVibrate}
            onCheckedChange={(v) => {
              p.set({ turnVibrate: v })
              if (v) vibrateOnce()
            }}
            testId="turn-vibrate-switch"
          />
        ) : null}
        <Row label={t('appearance.enter')} hint={t('appearance.enterHint')}>
          <Segmented<EnterBehavior>
            ariaLabel={t('appearance.enter')}
            value={p.enterBehavior}
            onChange={(v) => p.set({ enterBehavior: v })}
            options={[
              { value: 'auto', label: t('appearance.auto') },
              { value: 'send', label: t('appearance.enterSend') },
              { value: 'newline', label: t('appearance.enterNewline') },
            ]}
          />
        </Row>
        {/* WCAG 2.1.4：不带修饰键的单字符快捷键要能关掉（语音输入、误按） */}
        <SwitchRow label={t('appearance.singleKeyShortcuts')} hint={t('appearance.singleKeyShortcutsHint')} checked={p.singleKeyShortcuts} onCheckedChange={(v) => p.set({ singleKeyShortcuts: v })} testId="single-key-shortcuts-switch" />
      </Card>
    </div>
  )
}
