type File = { id: string; name: string; size: number; state: string }
type Tile = { file: File; x: number; y: number; w: number; h: number }

const paint: Record<string, string> = {
  open: 'var(--color-bug)',
  critical: 'var(--color-bug-deep)',
  high: 'var(--color-bug-text)',
  medium: 'var(--color-bug)',
  low: 'var(--color-bug-low)',
  unrated: 'var(--color-pipe)',
  checked: 'var(--color-good)',
  working: 'var(--color-work-soft)',
  fixed: 'var(--color-good-text)',
}

function sample(): File[] {
  return Array.from({ length: 34 }, (_, k) => {
    const spin = (k * 17 + 5) % 23
    return { id: `file_${k}.ts`, name: `file_${k}.ts`, size: 900 / (k + 2) + ((k * 7919) % 40), state: k === 4 || k === 9 ? 'working' : spin < 10 ? 'bare' : spin === 14 ? 'open' : 'checked' }
  })
}

function tiles(list: File[], x: number, y: number, w: number, h: number): Tile[] {
  const out: Tile[] = []
  const left = [...list].sort((a, b) => b.size - a.size)
  let sum = left.reduce((all, each) => all + each.size, 0)
  while (left.length > 0) {
    const wide = w >= h
    const short = Math.max(1, wide ? h : w)
    const scale = (w * h) / sum
    let row: File[] = []
    let held = 0
    let worst = Infinity
    while (left.length > row.length) {
      const next = left[row.length]!
      const all = held + next.size
      const thick = (all * scale) / short
      const ratio = Math.max(...[...row, next].map((each) => Math.max(thick / ((each.size * scale) / thick), (each.size * scale) / thick / thick)))
      if (ratio > worst) break
      row = [...row, next]
      held = all
      worst = ratio
    }
    const thick = (held * scale) / short
    let at = wide ? y : x
    for (const file of row) {
      const long = (file.size * scale) / thick
      out.push(wide ? { file, x, y: at, w: thick, h: long } : { file, x: at, y, w: long, h: thick })
      at += long
    }
    left.splice(0, row.length)
    sum -= held
    if (wide) {
      x += thick
      w -= thick
    } else {
      y += thick
      h -= thick
    }
  }
  return out
}

export default function Area({
  name = 'Feed',
  bugs = 2,
  files = sample(),
  wide = 340,
  tall = 260,
  small = false,
  named = true,
  chosen = '',
  worst = '',
  lit = [],
}: {
  name?: string
  bugs?: number
  files?: { id: string; name: string; size: number; state: string }[]
  wide?: number
  tall?: number
  small?: boolean
  named?: boolean
  chosen?: string
  worst?: string
  lit?: string[]
}) {
  const head = named ? (small ? 25 : 34) : 6
  const inner: [number, number, number, number] = [5, head, Math.max(1, wide - 10), Math.max(1, tall - head - 5)]
  const all = tiles(files, ...inner)
  const gap = small ? 0.7 : 1.2
  const room = Math.floor((wide - 20 - (bugs === 0 ? 0 : 7 * String(bugs).length + (small ? 4 : 44))) / (small ? 7.4 : 8.4))
  const corners = [[0, 0], [wide, 0], [0, tall], [wide, tall]]
  const picked = all.find((t) => t.file.id === chosen)
  const grain = (state: string) => `area-${state === 'claimed' || state === 'changed' ? state : 'bare'}-${small ? 's' : 'l'}`
  const shade = (id: string) => (lit.length === 0 ? {} : lit.includes(id) ? { stroke: 'var(--color-ink)', strokeWidth: 2 } : { opacity: 0.24 })
  return (
    <svg layer-name="Area" width={wide} height={tall} viewBox={`0 0 ${wide} ${tall}`} style={{ display: 'block', overflow: 'visible', flexShrink: 0 }}>
      <defs>
        <pattern id={grain('bare')} width={6} height={6} patternUnits="userSpaceOnUse" patternTransform={small ? 'scale(0.6667)' : undefined}>
          <rect width="6" height="6" style={{ fill: 'var(--color-wash)' }} />
          <path d="M0 0h2v2h-2zM3 3h2v2h-2z" style={{ fill: 'var(--color-grain)' }} />
        </pattern>
        <pattern id={grain('changed')} width={6} height={6} patternUnits="userSpaceOnUse" patternTransform={small ? 'scale(0.6667)' : undefined}>
          <rect width="6" height="6" style={{ fill: 'var(--color-wash)' }} />
          <path d="M0 0h3v3h-3zM3 3h3v3h-3z" style={{ fill: 'var(--color-good)' }} />
        </pattern>
        <pattern id={grain('claimed')} width={6} height={6} patternUnits="userSpaceOnUse" patternTransform={small ? 'scale(0.6667)' : undefined}>
          <rect width="6" height="6" style={{ fill: 'var(--color-wash)' }} />
          <path d="M0 0h3v3h-3zM3 3h3v3h-3z" style={{ fill: 'var(--color-bug)' }} />
        </pattern>
      </defs>
      <rect layer-name="Frame" data-area={name} width={wide} height={tall} style={{ fill: 'var(--color-sheet)', stroke: 'var(--color-line)', strokeWidth: 1.2 }} />
      {named && <text layer-name="Name" data-area={name} x={10} y={head * 0.68} style={{ fontFamily: 'var(--font-read)', fontWeight: 'var(--weight-firm)', fill: 'var(--color-ink)', fontSize: small ? 13 : 17 }}>{name.length > room ? `${name.slice(0, Math.max(1, room - 1))}…` : name}</text>}
      {named && bugs > 0 && <text layer-name="Bugs" data-area={name} x={wide - 10} y={head * 0.68} textAnchor="end" style={{ fontFamily: 'var(--font-read)', fontWeight: 'var(--weight-firm)', fill: 'var(--color-bug-text)', fontSize: small ? 11 : 13 }}>{small ? String(bugs) : `${bugs} ${bugs === 1 ? 'bug' : 'bugs'}`}</text>}
      <g layer-name="Files">
        {all.map((t) => (
          <rect key={t.file.id} layer-name={t.file.name} data-file={t.file.id} data-state={t.file.id === worst ? 'worst' : t.file.state} x={(t.x + gap).toFixed(1)} y={(t.y + gap).toFixed(1)} width={Math.max(0.8, t.w - 2 * gap).toFixed(1)} height={Math.max(0.8, t.h - 2 * gap).toFixed(1)} fill={paint[t.file.state] ? undefined : `url(#${grain(t.file.state)})`} style={{ ...(paint[t.file.state] ? { fill: paint[t.file.state] } : {}), ...shade(t.file.id), transition: 'fill var(--time-move)' }} />
        ))}
      </g>
      {picked && <rect layer-name="Chosen" x={picked.x} y={picked.y} width={picked.w} height={picked.h} pointerEvents="none" style={{ fill: 'none', stroke: 'var(--color-ink)', strokeWidth: 2.5 }} />}
      {!small && <g layer-name="Handles" pointerEvents="none">{corners.map(([x, y], k) => <rect key={k} x={x! - 3.5} y={y! - 3.5} width={7} height={7} style={{ fill: 'var(--color-sheet)', stroke: 'var(--color-iron)', strokeWidth: 1.2 }} />)}</g>}
    </svg>
  )
}
