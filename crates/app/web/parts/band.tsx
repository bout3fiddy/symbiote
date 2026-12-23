import Words from './words'

const cell = 6
const across = 80
const order = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5].map((each) => (each + 0.5) / 16)

function dither(rows: number, from: number, to: number, levels: number): string[] {
  const paths = Array.from({ length: levels }, () => '')
  for (let y = 0; y < rows; y += 1) {
    let start = 0
    let last = -1
    for (let x = 0; x <= across; x += 1) {
      const turn = (x / across) * Math.PI * 2
      const wave = 0.16 * Math.sin(turn + y * 0.9) + 0.1 * Math.sin(2 * turn - y)
      const at = Math.max(0, Math.min(levels - 1.001, from + ((y + 0.5) / rows) * (to - from) + wave))
      const level = x === across ? -2 : Math.floor(at) + (at % 1 > order[(y % 4) * 4 + (x % 4)]! ? 1 : 0)
      if (level === last) continue
      if (last >= 0) paths[last] += `M${start * cell} ${y * cell}h${(x - start) * cell}v${cell}h-${(x - start) * cell}z`
      start = x
      last = level
    }
  }
  return paths
}

const top = dither(16, 0, 1, 2)
const foot = dither(11, 0, 3, 4)
const strength = [1, 0.68, 0.38, 0]

export default function Band({
  tone = 'stone',
  pad = true,
  children = [<Words key="a" kind="hero">harbour, live</Words>, <Words key="b" firm>7 files being worked on, 3 idle</Words>],
}: {
  tone?: 'stone' | 'work'
  pad?: boolean
  children?: JSX.Element[]
}) {
  const paint = tone === 'work' ? 'var(--color-work)' : 'var(--color-stone)'
  const [wide, tall, low] = [across * cell, 16 * cell, 11 * cell]
  return (
    <div layer-name="Band" style={{ display: 'flex', flexDirection: 'column', position: 'relative', boxSizing: 'border-box', width: '100%', height: '100%', backgroundColor: paint, overflow: 'hidden', padding: pad ? '28px var(--spacing-l) 72px' : 0 }}>
      <svg layer-name="Top texture" style={{ position: 'absolute', top: 0, left: 0, width: '100%', height: tall }}>
        <defs>
          <pattern id={`band-top-${tone}`} width={wide} height={tall} patternUnits="userSpaceOnUse">
            <path d={top[0]} style={{ fill: 'var(--color-ink)', opacity: tone === 'work' ? 0.2 : 0.06 }} />
          </pattern>
        </defs>
        <rect width="100%" height={tall} fill={`url(#band-top-${tone})`} />
      </svg>
      <svg layer-name="Lower edge" style={{ position: 'absolute', bottom: 0, left: 0, width: '100%', height: low }}>
        <defs>
          <pattern id={`band-foot-${tone}`} width={wide} height={low} patternUnits="userSpaceOnUse">
            <rect width={wide} height={low} style={{ fill: 'var(--color-paper)' }} />
            {foot.slice(0, 3).map((d, k) => <path key={k} d={d} style={{ fill: tone === 'work' ? 'var(--color-work)' : 'var(--color-stone)', opacity: strength[k] }} />)}
          </pattern>
        </defs>
        <rect width="100%" height={low} fill={`url(#band-foot-${tone})`} />
      </svg>
      <div layer-name="On the band" style={{ display: 'flex', flexDirection: 'column', position: 'relative', gap: 'var(--spacing-xs)', width: '100%', minWidth: 0 }}>{children}</div>
    </div>
  )
}
