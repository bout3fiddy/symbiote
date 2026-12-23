import Words from './words'

const paint: Record<string, string> = {
  plain: 'var(--color-iron)',
  dim: 'var(--color-pipe)',
  bare: 'var(--color-grain)',
  bug: 'var(--color-bug)',
  good: 'var(--color-good)',
  work: 'var(--color-work)',
}

export default function Bars({
  rows = [
    { name: 'Nothing found', said: '218', href: '', parts: [{ share: 1, tone: 'plain' }] },
    { name: 'Bug fixed', said: '64', href: '', parts: [{ share: 0.3, tone: 'good' }] },
    { name: 'Fix failed', said: '52', href: '', parts: [{ share: 0.24, tone: 'bug' }] },
    { name: 'Reply cut off', said: '40', href: '', parts: [{ share: 0.18, tone: 'dim' }] },
  ],
}: {
  rows?: { name: string; said: string; href: string; parts: { share: number; tone: string }[] }[]
}) {
  return (
    <div layer-name="Bars" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-xs)', width: '100%', minWidth: 0 }}>
      {rows.map((row) => (
        <a key={row.name} layer-name={row.name} {...(row.href ? { href: row.href, 'data-press': '' } : {})} style={{ display: 'flex', flexDirection: 'column', justifyContent: 'center', gap: 6, minHeight: 'var(--spacing-target)', color: 'inherit', textDecoration: 'none' }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', gap: 'var(--spacing-m)' }}>
            <Words kind="small" firm cut>{row.name}</Words>
            <Words kind="small" tone="quiet" cut>{row.said}</Words>
          </div>
          <div layer-name="Track" style={{ display: 'flex', gap: 2, height: 'var(--spacing-s)' }}>
            {row.parts.filter((p) => p.share > 0).map((p, k) => (
              <div key={k} style={{ width: `${p.share * 100}%`, minWidth: 2, backgroundColor: paint[p.tone], borderRadius: 'var(--radius-plate)', transition: 'width var(--time-move) var(--ease-move)' }} />
            ))}
          </div>
        </a>
      ))}
    </div>
  )
}
