import Words from './words'

const paint: Record<string, string> = {
  plain: 'var(--color-iron)',
  dim: 'var(--color-pipe)',
  bare: 'var(--color-grain)',
  bug: 'var(--color-bug)',
  good: 'var(--color-good)',
  work: 'var(--color-work)',
}

export default function Columns({
  columns = Array.from({ length: 24 }, (_, k) => ({ name: `${String(k).padStart(2, '0')}:00`, parts: [{ value: (k * 7) % 9, tone: 'dim' }, { value: k % 4 === 1 ? 2 : 0, tone: 'bug' }, { value: k % 5 === 2 ? 3 : 0, tone: 'good' }] })),
  names = [{ name: 'Nothing found', tone: 'dim' }, { name: 'Bug proved', tone: 'bug' }, { name: 'Bug fixed', tone: 'good' }],
  at = -1,
  height = 120,
  money = false,
}: {
  columns?: { name: string; parts: { value: number; tone: string }[] }[]
  names?: { name: string; tone: string }[]
  at?: number
  height?: number
  money?: boolean
}) {
  const sum = (k: number) => columns[k]?.parts.reduce((all, p) => all + p.value, 0) ?? 0
  const top = Math.max(money ? 0.01 : 1, ...columns.map((_, k) => sum(k)))
  const said = (v: number) => (money ? `$${v.toFixed(2)}` : String(v))
  const picked = at >= 0 ? columns[at] : undefined
  const total = (tone: string) => columns.reduce((all, c) => all + (c.parts.find((p) => p.tone === tone)?.value ?? 0), 0)
  return (
    <div layer-name="Columns" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', width: '100%', minWidth: 0 }}>
      <div layer-name="Reading" style={{ display: 'flex', flexWrap: 'wrap', columnGap: 'var(--spacing-m)', rowGap: 'var(--spacing-xs)' }}>
        <Words kind="small" tone="quiet">{picked ? picked.name : 'In all'}</Words>
        {names.map((n) => (
          <span key={n.name} style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--spacing-s)' }}>
            <span style={{ display: 'block', width: 10, height: 10, borderRadius: 'var(--radius-plate)', backgroundColor: paint[n.tone] }} />
            <Words kind="small" firm>{`${n.name} ${said(picked ? picked.parts.find((p) => p.tone === n.tone)?.value ?? 0 : total(n.tone))}`}</Words>
          </span>
        ))}
      </div>
      <div layer-name="Plot" style={{ display: 'flex', alignItems: 'flex-end', gap: 2, height, borderBottom: 'var(--spacing-hair) solid var(--color-line)' }}>
        {columns.map((c, k) => (
          <div key={c.name} style={{ display: 'flex', flexDirection: 'column', justifyContent: 'flex-end', gap: 1, flex: '1 1 0', height: '100%', minWidth: 0, maxWidth: 56, backgroundColor: k === at ? 'var(--color-wash)' : 'transparent' }}>
            {c.parts.filter((p) => p.value > 0).reverse().map((p) => (
              <div key={p.tone} style={{ height: `${(p.value / top) * 96}%`, minHeight: 2, backgroundColor: paint[p.tone], borderRadius: 'var(--radius-plate)', transition: 'height var(--time-move) var(--ease-move)' }} />
            ))}
          </div>
        ))}
      </div>
      <div layer-name="Ends" style={{ display: 'flex', justifyContent: 'space-between' }}>
        <Words kind="small" tone="quiet">{columns[0]?.name ?? ''}</Words>
        <Words kind="small" tone="quiet">{columns.at(-1)?.name ?? ''}</Words>
      </div>
    </div>
  )
}
