type File = { id: string; name: string; size: number; state: string; stage: string }
type Tile = { file: File; x: number; y: number; w: number; h: number }

const paint: Record<string, string> = {
  open: 'var(--color-bug)',
  critical: 'var(--color-bug-deep)',
  high: 'var(--color-bug-text)',
  medium: 'var(--color-bug)',
  low: 'var(--color-bug-low)',
  unrated: 'var(--color-pipe)',
  checked: 'var(--color-good)',
  working: 'var(--color-work)',
  fixed: 'var(--color-good-text)',
}

function sample(): File[] {
  return Array.from({ length: 34 }, (_, k) => {
    const spin = (k * 17 + 5) % 23
    const stage = k === 4 ? 'Fix' : k === 9 ? 'Check' : ''
    return { id: `file_${k}.ts`, name: `file_${k}.ts`, size: 900 / (k + 2) + ((k * 7919) % 40), state: stage ? 'working' : spin < 10 ? 'bare' : spin === 14 ? 'open' : 'checked', stage }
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

type Box = [number, number, number, number]
const shared = (a: Box, b: Box) => Math.max(0, Math.min(a[0] + a[2], b[0] + b[2]) - Math.max(a[0], b[0])) * Math.max(0, Math.min(a[1] + a[3], b[1] + b[3]) - Math.max(a[1], b[1]))
const box_of = (t: Tile): Box => [t.x, t.y, t.w, t.h]

function flags(all: Tile[], [x, y, w, h]: Box, size: number): { box: Box; word: string; inside: boolean }[] {
  const out: { box: Box; word: string; inside: boolean }[] = []
  const [tall, wide_of] = [size + 9, (t: Tile) => t.file.stage.length * size * 0.6 + 12]
  const holds = (t: Tile) => t.w >= wide_of(t) && t.h >= tall
  for (const t of all.filter((each) => each.file.stage !== '').sort((a, b) => Number(holds(b)) - Number(holds(a)))) {
    const wide = wide_of(t)
    if (holds(t)) {
      out.push({ box: [t.x + (t.w - wide) / 2, t.y + (t.h - tall) / 2, wide, tall], word: t.file.stage, inside: true })
      continue
    }
    const spots: Box[] = Array.from({ length: 9 }, (_, k) => k / 8).flatMap((k): Box[] => {
      const down = t.y - tall + 2 + (t.h + tall - 4) * k
      const over = t.x - wide + 2 + (t.w + wide - 4) * k
      return [[t.x + t.w - 2, down, wide, tall], [t.x - wide + 2, down, wide, tall], [over, t.y - tall + 2, wide, tall], [over, t.y + t.h - 2, wide, tall]]
    })
    const cost = (at: Box) =>
      all.reduce((sum, each) => sum + (each === t ? 0 : each.file.stage ? 6 : each.file.state === 'open' ? 3 : 0) * shared(at, box_of(each)), 0) +
      0.5 * Math.hypot(at[0] + wide / 2 - t.x - t.w / 2, at[1] + tall / 2 - t.y - t.h / 2)
    const fits = spots.filter((at) => at[0] >= x && at[0] + wide <= x + w && at[1] >= y && at[1] + tall <= y + h)
    const best = fits.filter((at) => out.every((each) => shared(at, each.box) === 0)).sort((a, b) => cost(a) - cost(b))[0]
    if (best) out.push({ box: best, word: t.file.stage, inside: false })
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
  lit = [],
}: {
  name?: string
  bugs?: number
  files?: { id: string; name: string; size: number; state: string; stage: string }[]
  wide?: number
  tall?: number
  small?: boolean
  named?: boolean
  chosen?: string
  lit?: string[]
}) {
  const head = named ? (small ? 25 : 34) : 6
  const size = small ? 11 : 13
  const inner: Box = [5, head, Math.max(1, wide - 10), Math.max(1, tall - head - 5)]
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
          <rect key={t.file.id} layer-name={t.file.name} data-file={t.file.id} x={(t.x + gap).toFixed(1)} y={(t.y + gap).toFixed(1)} width={Math.max(0.8, t.w - 2 * gap).toFixed(1)} height={Math.max(0.8, t.h - 2 * gap).toFixed(1)} fill={paint[t.file.state] ? undefined : `url(#${grain(t.file.state)})`} style={{ ...(paint[t.file.state] ? { fill: paint[t.file.state] } : {}), ...shade(t.file.id), transition: 'fill var(--time-move)' }} />
        ))}
      </g>
      {picked && <rect layer-name="Chosen" x={picked.x} y={picked.y} width={picked.w} height={picked.h} pointerEvents="none" style={{ fill: 'none', stroke: 'var(--color-ink)', strokeWidth: 2.5 }} />}
      {!small && lit.length === 0 && (
        <g layer-name="Stages" pointerEvents="none">
          {flags(all, inner, size).map((f, k) => (
            <g key={k}>
              {!f.inside && <rect x={f.box[0]} y={f.box[1]} width={f.box[2]} height={f.box[3]} style={{ fill: 'var(--color-work)' }} />}
              <text x={f.box[0] + f.box[2] / 2} y={f.box[1] + f.box[3] / 2 + size * 0.36} textAnchor="middle" style={{ fontFamily: 'var(--font-read)', fontWeight: 'var(--weight-firm)', fill: 'var(--color-sheet)', fontSize: size }}>{f.word}</text>
            </g>
          ))}
        </g>
      )}
      {!small && <g layer-name="Handles" pointerEvents="none">{corners.map(([x, y], k) => <rect key={k} x={x! - 3.5} y={y! - 3.5} width={7} height={7} style={{ fill: 'var(--color-sheet)', stroke: 'var(--color-iron)', strokeWidth: 1.2 }} />)}</g>}
    </svg>
  )
}
