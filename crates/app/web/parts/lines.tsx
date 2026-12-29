import Words from './words'

const paint: Record<string, string> = {
  plain: 'var(--color-iron)',
  dim: 'var(--color-pipe)',
  bare: 'var(--color-grain)',
  bug: 'var(--color-bug)',
  good: 'var(--color-good)',
  work: 'var(--color-work)',
}

export default function Lines({
  series = [
    { name: 'Code', tone: 'plain', values: [8, 14, 22, 31, 45, 52, 66, 78, 84, 97, 104] },
    { name: 'Tests', tone: 'dim', values: [1, 3, 7, 12, 18, 26, 31, 38, 44, 51, 58] },
  ],
  labels = ['1 Dec', '2 Dec', '3 Dec', '4 Dec', '5 Dec', '6 Dec', '7 Dec', '8 Dec', '9 Dec', '10 Dec', '11 Dec'],
  unit = 'thousand lines',
  at = -1,
  height = 0,
  small = false,
}: {
  series?: { name: string; tone: string; values: (number | null)[] }[]
  labels?: string[]
  unit?: string
  at?: number
  height?: number
  small?: boolean
}) {
  const tall = height || (small ? 28 : 180)
  const count = Math.max(1, labels.length - 1)
  const top = Math.max(1, ...series.flatMap((s) => s.values.map((v) => v ?? 0)))
  const shown = at >= 0 && at <= labels.length - 1 ? Math.round(at) : labels.length - 1
  const place = (v: number, k: number) => `${((k / count) * 100).toFixed(2)} ${(100 - (v / top) * 94).toFixed(2)}`
  const path = (values: (number | null)[]) =>
    values.map((v, k) => (v === null ? '' : `${k === 0 || values[k - 1] === null || values[k - 1] === undefined ? 'M' : 'L'}${place(v, k)}`)).join('')
  const said = (v: number | null | undefined) => (v === null || v === undefined ? 'none' : v.toLocaleString('en-GB', { maximumFractionDigits: 1 }))
  const plot = (
    <div layer-name="Plot" style={{ display: 'flex', position: 'relative', height: tall, borderBottom: small ? 'none' : 'var(--spacing-hair) solid var(--color-line)' }}>
      <svg viewBox="0 0 100 100" preserveAspectRatio="none" style={{ display: 'block', width: '100%', height: '100%', overflow: 'visible' }}>
        {!small && <path d="M0 6H100M0 53H100" style={{ vectorEffect: 'non-scaling-stroke', fill: 'none', stroke: 'var(--color-wash)', strokeWidth: 1 }} />}
        {series.map((s, k) => (
          <g key={s.name}>
            {k === 0 && <path d={`${path(s.values)}L100 100L0 100Z`} style={{ fill: paint[s.tone], opacity: 0.12 }} />}
            <path d={path(s.values)} style={{ vectorEffect: 'non-scaling-stroke', fill: 'none', stroke: paint[s.tone], strokeWidth: 2, strokeLinejoin: 'round' }} />
          </g>
        ))}
        {at >= 0 && <path d={`M${((Math.min(at, count) / count) * 100).toFixed(3)} 0V100`} style={{ vectorEffect: 'non-scaling-stroke', stroke: 'var(--color-ink)', strokeWidth: 1 }} />}
      </svg>
    </div>
  )
  if (small) return <div layer-name="Small line" style={{ display: 'flex', flexDirection: 'column', width: 72, flexShrink: 0 }}>{plot}</div>
  return (
    <div layer-name="Lines" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', width: '100%', minWidth: 0 }}>
      <div layer-name="Reading" style={{ display: 'flex', flexWrap: 'wrap', columnGap: 'var(--spacing-m)', rowGap: 'var(--spacing-xs)' }}>
        <Words kind="small" tone="quiet">{labels[shown] ?? ''}</Words>
        {series.map((s) => (
          <span key={s.name} style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--spacing-s)' }}>
            <span style={{ display: 'block', width: 12, height: 3, backgroundColor: paint[s.tone] }} />
            <Words kind="small" firm>{`${s.name} ${said(s.values[shown])}`}</Words>
          </span>
        ))}
      </div>
      {plot}
      <div layer-name="Ends" style={{ display: 'flex', justifyContent: 'space-between', gap: 'var(--spacing-s)' }}>
        <Words kind="small" tone="quiet">{labels[0] ?? ''}</Words>
        <Words kind="small" tone="quiet">{unit}</Words>
        <Words kind="small" tone="quiet">{labels.at(-1) ?? ''}</Words>
      </div>
    </div>
  )
}
