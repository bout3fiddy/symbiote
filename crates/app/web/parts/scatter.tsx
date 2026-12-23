import Words from './words'

const paint: Record<string, string> = {
  plain: 'var(--color-iron)',
  dim: 'var(--color-pipe)',
  bare: 'var(--color-grain)',
  bug: 'var(--color-bug)',
  good: 'var(--color-good)',
  work: 'var(--color-work)',
}

export default function Scatter({
  dots = Array.from({ length: 60 }, (_, k) => ({ id: String(k), x: ((k * 37) % 61) / 61, y: (((k * 53) % 59) / 59) * (0.35 + ((k * 37) % 61) / 100), tone: k % 11 === 3 ? 'bug' : k % 13 === 5 ? 'good' : 'dim' })),
  across = 'Edited more often',
  upward = 'Harder to follow',
  chosen = '14',
  height = 300,
}: {
  dots?: { id: string; x: number; y: number; tone: string }[]
  across?: string
  upward?: string
  chosen?: string
  height?: number
}) {
  const rank = (d: { id: string; tone: string }) => (d.id === chosen ? 3 : d.tone === 'bug' ? 2 : d.tone === 'good' ? 1 : 0)
  return (
    <div layer-name="Scatter" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', width: '100%', minWidth: 0 }}>
      <Words kind="small" tone="quiet">{upward}</Words>
      <div layer-name="Field" style={{ display: 'flex', position: 'relative', height, borderLeft: 'var(--spacing-hair) solid var(--color-line)', borderBottom: 'var(--spacing-hair) solid var(--color-line)' }}>
        {[...dots].sort((a, b) => rank(a) - rank(b)).map((d) => {
          const on = d.id === chosen
          const size = on ? 14 : d.tone === 'dim' ? 7 : 9
          return (
            <div
              key={d.id}
              style={{
                position: 'absolute',
                left: `calc(${(d.x * 97 + 1).toFixed(2)}% - ${size / 2}px)`,
                bottom: `calc(${(d.y * 95 + 1).toFixed(2)}% - ${size / 2}px)`,
                width: size,
                height: size,
                boxSizing: 'border-box',
                borderRadius: 'var(--radius-plate)',
                backgroundColor: paint[d.tone],
                border: on ? '2px solid var(--color-ink)' : 'none',
                opacity: on || d.tone !== 'dim' ? 1 : 0.7,
              }}
            />
          )
        })}
      </div>
      <div style={{ display: 'flex', justifyContent: 'flex-end' }}><Words kind="small" tone="quiet">{across}</Words></div>
    </div>
  )
}
