import { useId } from 'react'
import { Check } from 'lucide-react'
import { useTranslation } from 'react-i18next'
import { PALETTES, PALETTE_IDS, type Palette } from './palettes'

/** 缩略图在局部套用预览配色，和页面一起跟随根元素上的深浅模式。 */
function PalettePreview({ palette }: { palette: Palette }) {
  return (
    <span aria-hidden data-palette={palette} className="grid h-16 grid-cols-[30%_1fr] overflow-hidden rounded-sm border border-border-strong bg-bg @sm:h-20 @max-[15rem]:h-14">
      <span className="flex flex-col gap-1 border-r border-border bg-bg-subtle px-1 pt-2.5 @xs:px-1.5 @sm:px-2">
        <span className="h-1 w-2/3 rounded-full bg-accent" />
        <span className="h-1 rounded-full bg-fg-muted/25" />
        <span className="h-1 w-4/5 rounded-full bg-fg-muted/25" />
      </span>
      <span className="flex min-w-0 flex-col gap-1.5 p-1.5 @xs:p-2">
        <span className="h-1 w-1/2 rounded-full bg-fg-strong" />
        <span className="h-2.5 w-3/5 self-end rounded-sm bg-accent-subtle" />
        <span className="h-1 w-1/3 rounded-full bg-bg-muted" />
        <span className="mt-auto h-2 w-1/3 self-end rounded-sm bg-accent" />
      </span>
    </span>
  )
}

export function PalettePicker({ value, onChange }: { value: Palette; onChange: (value: Palette) => void }) {
  const { t } = useTranslation()
  const groupId = useId()
  return (
    <div className="space-y-2 px-4 py-3">
      <p id={groupId} className="text-sm font-medium">{t('appearance.palette')}</p>
      <div role="radiogroup" aria-labelledby={groupId} className="grid max-w-md grid-cols-3 gap-2 @sm:gap-3 @max-[15rem]:grid-cols-1">
        {PALETTE_IDS.map((palette) => (
          <label
            key={palette}
            className="relative grid min-w-0 cursor-pointer gap-1.5 rounded-md border border-transparent p-1 text-left text-sm text-fg-muted hover:bg-bg-hover hover:text-fg has-checked:border-accent has-checked:bg-accent-subtle has-checked:text-accent-text has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-accent @max-[15rem]:grid-cols-[4rem_minmax(0,1fr)] @max-[15rem]:items-center @max-[15rem]:pr-6 forced-colors:has-checked:border-[Highlight] forced-colors:has-focus-visible:outline-[Highlight]"
          >
            <input
              type="radio"
              name={groupId}
              value={palette}
              checked={value === palette}
              onChange={() => onChange(palette)}
              className="absolute inset-0 z-10 size-full cursor-pointer opacity-0"
            />
            <PalettePreview palette={palette} />
            <span className="px-0.5 wrap-break-word">{t(PALETTES[palette])}</span>
            {value === palette ? (
              <span aria-hidden className="absolute top-1.5 right-1.5 rounded-sm bg-accent-text p-0.5 text-bg @max-[15rem]:top-1/2 @max-[15rem]:-translate-y-1/2 forced-colors:bg-[Highlight] forced-colors:text-[HighlightText] forced-colors:forced-color-adjust-none">
                <Check className="size-icon" />
              </span>
            ) : null}
          </label>
        ))}
      </div>
    </div>
  )
}
