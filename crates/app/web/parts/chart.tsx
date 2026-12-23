type Node = { id: string; name: string; x: number; y: number; size: number; state: string; kind: string; label: boolean; share: number; said: string }
type Wire = { from: string; to: string; weight: number; traced: boolean }

const tones: Record<string, string> = {
  bare: 'var(--color-dock)',
  checked: 'var(--color-hull)',
  open: 'var(--color-breach)',
  fixed: 'var(--color-sealed)',
  working: 'var(--color-core)',
}

function sample(): { nodes: Node[]; wires: Wire[] } {
  const spots: [string, number, number, number, number, string][] = [
    ['Canvas', 310, 190, 46, 0.7, '2 open bugs'], ['Chat', 150, 120, 34, 0.4, ''], ['Server', 470, 130, 40, 0.55, '1 open bug'], ['Storage', 560, 270, 26, 0.9, ''],
    ['Agents', 390, 320, 30, 0.2, ''], ['Media', 200, 300, 24, 0.6, ''], ['Guests', 80, 250, 20, 0, ''],
  ]
  const ends: [number, number, number, boolean][] = [[0, 1, 0.9, true], [0, 2, 1, true], [2, 3, 0.7, false], [0, 4, 0.5, true], [0, 5, 0.6, false], [1, 6, 0.3, false], [2, 4, 0.4, false], [5, 6, 0.2, false]]
  return {
    nodes: spots.map(([name, x, y, size, share, said]) => ({ id: name, name, x, y, size, share, said, state: 'checked', kind: 'area', label: true })),
    wires: ends.map(([a, b, weight, traced]) => ({ from: spots[a]![0], to: spots[b]![0], weight, traced })),
  }
}

function filled(r: number, share: number): string {
  const [c, level] = [r * 0.45, r - 2 * r * Math.max(0, Math.min(1, share))]
  const side = level < -c ? r - (-c - level) : level > c ? r - (level - c) : r
  const corners = [[side, level], ...(level < -c ? [[r, -c]] : []), ...(level < c ? [[r, c]] : []), [c, r], [-c, r], ...(level < c ? [[-r, c]] : []), ...(level < -c ? [[-r, -c]] : []), [-side, level]]
  return `M${corners.map((p) => p.map((v) => v!.toFixed(1)).join(' ')).join('L')}Z`
}

const eight = (r: number) => `M${-r} ${-r * 0.45}L${-r * 0.45} ${-r}L${r * 0.45} ${-r}L${r} ${-r * 0.45}L${r} ${r * 0.45}L${r * 0.45} ${r}L${-r * 0.45} ${r}L${-r} ${r * 0.45}Z`

export default function Chart({
  wide = 640,
  tall = 400,
  nodes = sample().nodes,
  wires = sample().wires,
  chosen = '',
}: {
  wide?: number
  tall?: number
  nodes?: { id: string; name: string; x: number; y: number; size: number; state: string; kind: string; label: boolean; share: number; said: string }[]
  wires?: { from: string; to: string; weight: number; traced: boolean }[]
  chosen?: string
}) {
  const by = new Map(nodes.map((n) => [n.id, n]))
  const near = new Set(wires.flatMap((w) => (w.from === chosen ? [w.to] : w.to === chosen ? [w.from] : [])))
  const picked = by.has(chosen)
  const lit = (id: string) => !picked || id === chosen || near.has(id)
  const rank = (w: Wire) => (w.from === chosen || w.to === chosen ? 2 : w.traced ? 1 : 0)
  const settle = 'opacity var(--time-move), stroke var(--time-move)'
  return (
    <svg layer-name="Chart" viewBox={`0 0 ${wide} ${tall}`} style={{ display: 'block', width: '100%', height: 'auto', overflow: 'visible' }}>
      <g layer-name="Wires">
        {[...wires].sort((a, b) => rank(a) - rank(b)).map((w) => {
          const [a, b] = [by.get(w.from), by.get(w.to)]
          if (!a || !b) return null
          const own = rank(w) === 2
          const [mx, my] = [(a.x + b.x) / 2, (a.y + b.y) / 2]
          const [bx, by_] = [mx - (b.y - a.y) * 0.09, my + (b.x - a.x) * 0.09]
          return (
            <path
              key={`${w.from} ${w.to}`}
              d={`M${a.x.toFixed(1)} ${a.y.toFixed(1)}Q${bx.toFixed(1)} ${by_.toFixed(1)} ${b.x.toFixed(1)} ${b.y.toFixed(1)}`}
              style={{ fill: 'none', stroke: w.traced ? 'var(--color-hull-dim)' : 'var(--color-seam)', strokeWidth: 1 + w.weight * (a.kind === 'area' && b.kind === 'area' ? 7 : 1.6), opacity: picked && !own ? 0.18 : 1, transition: settle }}
            />
          )
        })}
      </g>
      <g layer-name="Stations">
        {nodes.map((n) => {
          const area = n.kind === 'area'
          const on = n.id === chosen
          return (
            <g key={n.id} data-node={n.id} style={{ transform: `translate(${n.x.toFixed(1)}px, ${n.y.toFixed(1)}px)`, opacity: lit(n.id) ? 1 : 0.3, cursor: 'pointer', transition: 'transform var(--time-move) var(--ease-move), opacity var(--time-move)' }}>
              {area && <path d={eight(n.size + 7)} style={{ fill: 'var(--color-armour)', stroke: on ? 'var(--color-text)' : 'var(--color-rim)', strokeWidth: on ? 2 : 1 }} />}
              {area && <path d={eight(n.size)} style={{ fill: 'var(--color-deck)' }} />}
              {area && n.share > 0 && <path d={filled(n.size, n.share)} style={{ fill: 'var(--color-hull)' }} />}
              {!area && <path d={`M${-n.size} ${-n.size}H${n.size}V${n.size}H${-n.size}Z`} style={{ fill: tones[n.state] ?? tones.checked, stroke: on ? 'var(--color-text)' : n.state === 'bare' ? 'var(--color-hull-dim)' : 'var(--color-dock)', strokeWidth: on ? 2.4 : 1.2 }} />}
            </g>
          )
        })}
      </g>
      <g layer-name="Names">
        {nodes.filter((n) => n.label || n.id === chosen).map((n) => {
          const half = n.name.length * 3.7
          const down = n.y + n.size + (n.kind === 'area' ? 24 : 15)
          return (
            <text key={n.id} x={Math.max(half, Math.min(wide - half, n.x)).toFixed(1)} y={down.toFixed(1)} style={{ fill: 'var(--color-text)', stroke: 'var(--color-dock)', strokeWidth: 4, strokeLinejoin: 'round', paintOrder: 'stroke', fontFamily: 'var(--font-read)', fontSize: 13, fontWeight: 600, textAnchor: 'middle', opacity: lit(n.id) ? 1 : 0.3, pointerEvents: 'none', transition: settle }}>
              {n.name}
              {n.said && <tspan x={n.x.toFixed(1)} dy="17" style={{ fill: 'var(--color-breach)' }}>{n.said}</tspan>}
            </text>
          )
        })}
      </g>
    </svg>
  )
}
