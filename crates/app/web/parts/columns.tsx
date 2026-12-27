import Words from './words'

const paint: Record<string, string> = {
  plain: 'var(--color-iron)',
  dim: 'var(--color-pipe)',
  bare: 'var(--color-grain)',
  bug: 'var(--color-bug)',
  good: 'var(--color-good)',
  fixed: 'var(--color-good-text)',
  work: 'var(--color-work)',
  critical: 'var(--color-bug-deep)',
  high: 'var(--color-bug-text)',
  medium: 'var(--color-bug)',
  low: 'var(--color-bug-mid)',
  unrated: 'var(--color-pipe)',
}

const grain: Record<string, string> = {
  claimed: 'conic-gradient(var(--color-bug) 25%, transparent 0 50%, var(--color-bug) 0 75%, transparent 0)',
  changed: 'conic-gradient(var(--color-good) 25%, transparent 0 50%, var(--color-good) 0 75%, transparent 0)',
}
const fill = (tone: string) => (grain[tone] ? { backgroundImage: grain[tone], backgroundSize: '6px 6px' } : { backgroundColor: paint[tone] })

export default function Columns({
  columns = Array.from({ length: 24 }, (_, k) => ({ name: `${String(k).padStart(2, '0')}:00`, parts: [{ value: (k * 7) % 9, tone: 'dim' }, { value: k % 4 === 1 ? 2 : 0, tone: 'bug' }, { value: k % 5 === 2 ? 3 : 0, tone: 'good' }] })),
  names = [{ name: 'Nothing found', tone: 'dim' }, { name: 'Bug proved', tone: 'bug' }, { name: 'Bug fixed', tone: 'good' }],
  at = -1,
  height = 120,
  money = false,
  percent = false,
  last = '',
  beside = false,
  caption = '',
}: {
  columns?: { name: string; parts: { value: number; tone: string }[] }[]
  names?: { name: string; tone: string; above?: boolean }[]
  at?: number
  height?: number
  money?: boolean
  percent?: boolean
  last?: string
  beside?: boolean
  caption?: string
}) {
  const tall = (parts: { value: number }[]) => parts.reduce((all, p) => (beside ? Math.max(all, p.value) : all + p.value), 0)
  const top = Math.max(money ? 0.01 : 6, ...columns.map((c) => tall(c.parts)))
  const said = (v: number) => (money ? `$${v.toFixed(2)}` : `${Math.round(v).toLocaleString('en-GB')}${percent ? '%' : ''}`)
  const picked = at >= 0 ? columns[at] : last ? columns.at(-1) : undefined
  const layers = (parts: { value: number; tone: string }[]) => parts.filter((p) => p.value > 0).reverse()
  const total = (tone: string) => columns.reduce((all, c) => all + (c.parts.find((p) => p.tone === tone)?.value ?? 0), 0)
  return (
    <div layer-name="Columns" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', width: '100%', minWidth: 0 }}>
      <div layer-name="Reading" style={{ display: 'flex', flexWrap: 'wrap', columnGap: 'var(--spacing-m)', rowGap: 'var(--spacing-xs)' }}>
        <Words kind="small" tone="quiet">{caption || (at >= 0 ? picked?.name ?? '' : last || 'In all')}</Words>
        {(caption ? [] : names).map((n) => (
          <span key={n.name} style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--spacing-s)' }}>
            <span style={{ display: 'block', width: 12, height: 12, ...fill(n.tone) }} />
            <Words kind="small" firm>{n.above && at < 0 ? n.name : `${n.name} ${said(picked ? picked.parts.find((p) => p.tone === n.tone)?.value ?? 0 : total(n.tone))}`}</Words>
          </span>
        ))}
      </div>
      <div layer-name="Plot" style={{ display: 'flex', alignItems: 'flex-end', gap: beside ? 6 : 2, height, maxWidth: columns.length * 120, borderBottom: 'var(--spacing-hair) solid var(--color-line)' }}>
        {columns.map((c, k) => (
          <div key={c.name} style={{ display: 'flex', alignItems: 'flex-end', gap: 1, flex: '1 1 0', height: '100%', minWidth: 0, backgroundColor: k === at ? 'var(--color-wash)' : 'transparent' }}>
            {beside ? c.parts.map((p) => <div key={p.tone} style={{ flex: '1 1 0', height: `${(p.value / top) * 96}%`, minHeight: p.value > 0 ? 2 : 0, transition: 'height var(--time-move) var(--ease-move)', ...fill(p.tone) }} />) : (
              <div style={{ display: 'flex', flexDirection: 'column', gap: 1, flex: '1 1 0', height: `${(tall(c.parts) / top) * 96}%`, minHeight: 3 * layers(c.parts).length, transition: 'height var(--time-move) var(--ease-move)' }}>
                {layers(c.parts).map((p) => <div key={p.tone} style={{ flexGrow: p.value / tall(c.parts), flexShrink: 1, flexBasis: 0, minHeight: 2, ...fill(p.tone) }} />)}
              </div>
            )}
          </div>
        ))}
      </div>
      <div layer-name="Ends" style={{ display: 'flex', justifyContent: 'space-between', maxWidth: columns.length * 120 }}>
        <Words kind="small" tone="quiet">{columns[0]?.name ?? ''}</Words>
        <Words kind="small" tone="quiet">{columns.at(-1)?.name ?? ''}</Words>
      </div>
    </div>
  )
}
