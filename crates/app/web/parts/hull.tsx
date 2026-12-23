type Plate = { id: string; name: string; area: string; size: number; state: string }
type Point = [along: number, across: number]
type Section = { name: string; from: number; to: number; half: number; bow: boolean; stern: boolean }

const shape = [0.66, 0.9, 1, 0.94, 0.82, 0.96, 0.7, 0.8, 0.6]
const tones: Record<string, string> = {
  bare: 'var(--color-dock)',
  checked: 'var(--color-hull)',
  open: 'var(--color-breach)',
  fixed: 'var(--color-sealed)',
}

function sample(): Plate[] {
  const areas = ['Canvas', 'Chat', 'Server', 'Storage', 'Agents', 'Media', 'Guests']
  const counts = [18, 26, 30, 20, 24, 14, 10]
  return areas.flatMap((area, a) =>
    Array.from({ length: counts[a]! }, (_, k) => {
      const spin = (a * 31 + k * 17) % 23
      const state = spin < 7 ? 'bare' : spin === 9 || spin === 14 ? 'open' : spin === 11 ? 'fixed' : 'checked'
      return { id: `${area}-${k}`, name: `${area.toLowerCase()}_${k}.ts`, area, size: 60 + ((k * 7919 + a * 104729) % 640), state }
    }),
  )
}

function halfAt(s: Section, at: number): number {
  const long = s.to - s.from
  const cut = Math.min(14, long * 0.2)
  const into = at - s.from
  if (s.bow) return s.half * (0.3 + 0.7 * Math.min(1, Math.max(0, into) / (long * 0.86)) ** 0.62)
  if (s.stern && into > long * 0.6) return s.half * (1 - 0.3 * ((into - long * 0.6) / (long * 0.4)))
  if (into < cut) return s.half * (0.86 + (0.14 * into) / cut)
  if (long - into < cut) return s.half * (0.86 + (0.14 * (long - into)) / cut)
  return s.half
}

function sectionsOf(plates: Plate[], length: number, half: number, focus: string): Section[] {
  const names = [...new Set(plates.map((p) => p.area))]
  const sizes = names.map((n) => plates.filter((p) => p.area === n).reduce((sum, p) => sum + p.size, 0))
  const gap = 12
  const least = 34
  const room = length - gap * (names.length - 1)
  const raw = sizes.map((size, k) => size / shape[k % shape.length]!)
  const total = raw.reduce((sum, each) => sum + each, 0) || 1
  const spare = room - least * names.length
  const share = (k: number) => (names.includes(focus) ? (names[k] === focus ? 0.86 : 0.14 * (raw[k]! / total)) : raw[k]! / total)
  let at = 0
  return names.map((name, k) => {
    const long = least + spare * share(k)
    const from = at
    at += long + gap
    return { name, from, to: from + long, half: half * shape[k % shape.length]!, bow: k === 0, stern: k === names.length - 1 }
  })
}

function tile(list: Plate[], x: number, y: number, w: number, h: number): { plate: Plate; x: number; y: number; w: number; h: number }[] {
  const out: { plate: Plate; x: number; y: number; w: number; h: number }[] = []
  const left = [...list].sort((a, b) => b.size - a.size)
  let sum = left.reduce((all, p) => all + p.size, 0)
  while (left.length > 0) {
    const wide = w >= h
    const side = wide ? h : w
    const scale = (w * h) / Math.max(1, sum)
    let row: Plate[] = []
    let best = Infinity
    while (row.length < left.length) {
      const next = left.slice(0, row.length + 1)
      const area = next.reduce((all, p) => all + p.size, 0) * scale
      const worst = Math.max(...next.map((p) => {
        const each = p.size * scale
        return Math.max((side * side * each) / (area * area), (area * area) / (side * side * each))
      }))
      if (worst > best) break
      best = worst
      row = next
    }
    const held = row.reduce((all, p) => all + p.size, 0)
    const deep = (held * scale) / side
    let along = 0
    for (const plate of row) {
      const long = (plate.size / held) * side
      out.push(wide ? { plate, x, y: y + along, w: deep, h: long } : { plate, x: x + along, y, w: long, h: deep })
      along += long
    }
    if (wide) {
      x += deep
      w -= deep
    } else {
      y += deep
      h -= deep
    }
    sum -= held
    left.splice(0, row.length)
  }
  return out
}

function layout(plates: Plate[], length: number, half: number, focus: string) {
  const sections = sectionsOf(plates, length, half, focus)
  const spine = 5
  const placed: { plate: Plate; corners: Point[]; middle: Point; w: number; h: number }[] = []
  for (const s of sections) {
    const sides: [Plate[], Plate[]] = [[], []]
    const held = [0, 0]
    for (const p of plates.filter((each) => each.area === s.name).sort((a, b) => b.size - a.size)) {
      const to = held[0]! <= held[1]! ? 0 : 1
      sides[to]!.push(p)
      held[to]! += p.size
    }
    sides.forEach((side, port) => {
      for (const t of tile(side, s.from, 0, s.to - s.from, s.half - spine)) {
        const sign = port === 0 ? -1 : 1
        const cross = (at: number, deep: number) => sign * (spine + (deep / (s.half - spine)) * (halfAt(s, at) - spine))
        const inset = Math.min(0.9, t.w * 0.2, t.h * 0.2)
        const a = t.x + inset
        const b = t.x + t.w - inset
        const near = t.y + inset
        const far = t.y + t.h - inset
        const stops = [0, 0.25, 0.5, 0.75, 1].map((q) => a + (b - a) * q)
        placed.push({
          plate: t.plate,
          corners: [...stops.map((q): Point => [q, cross(q, near)]), ...stops.reverse().map((q): Point => [q, cross(q, far)])],
          middle: [(a + b) / 2, cross((a + b) / 2, (near + far) / 2)],
          w: b - a,
          h: far - near,
        })
      }
    })
  }
  return { sections, placed }
}

export default function Hull({
  turn = 'across',
  working = true,
  plates = sample(),
  held = ['Server-4', 'Agents-9'],
  focus = '',
  chosen = '',
  wires = [],
  names = true,
  text = 13,
}: {
  turn?: 'across' | 'up'
  working?: boolean
  plates?: { id: string; name: string; area: string; size: number; state: string }[]
  held?: string[]
  focus?: string
  chosen?: string
  wires?: string[]
  names?: boolean
  text?: number
}) {
  const up = turn === 'up'
  const length = up ? 600 : 960
  const half = up ? 92 : 112
  const reach = up ? 18 : 22
  const wide = up ? 390 : 1120
  const tall = up ? 720 : 346 + text * 2
  const start = up ? 62 : 80
  const centre = up ? 134 : 166
  const { sections, placed } = layout(plates, length, half, focus)
  const at = ([s, c]: Point): Point => (up ? [centre + c, start + s] : [start + s, centre + c])
  const say = (p: Point) => at(p).map((n) => n.toFixed(1)).join(' ')
  const line = (points: Point[]) => `M${points.map(say).join('L')}Z`
  const edge = (s: number): number => {
    const on = sections.find((each) => s <= each.to + 6) ?? sections.at(-1)
    return on ? halfAt(on, Math.min(on.to, Math.max(on.from, s))) : 0
  }
  const smooth = (s: number) => [-36, -18, 0, 18, 36].reduce((sum, d) => sum + edge(Math.max(0, Math.min(length, s + d))), 0) / 5 + reach

  const hubs = sections.slice(1).map((s) => s.from - 6)
  const stops = [4, ...hubs, length - 6]
  const rails: Point[][] = []
  const grooves: Point[][] = []
  const fins: Point[][] = []
  for (const sign of [-1, 1]) {
    stops.slice(1).forEach((to, n) => {
      const from = stops[n]! + 13
      const count = Math.max(1, Math.round((to - 13 - from) / 46))
      const pace = (to - 13 - from) / count
      for (let k = 0; k < count; k += 1) {
        const s = from + pace * k
        const e = s + pace - 4
        const [a, b] = [smooth(s), smooth(e)]
        const bevel = Math.min(6, pace * 0.2)
        rails.push([[s + bevel, sign * a], [e - bevel, sign * b], [e, sign * (b + 5)], [e, sign * (b + 9)], [e - bevel, sign * (b + 14)], [s + bevel, sign * (a + 14)], [s, sign * (a + 9)], [s, sign * (a + 5)]])
        grooves.push([[s + bevel + 3, sign * (a + 7)], [e - bevel - 3, sign * (b + 7)]])
        if (pace > 26 && (k % 2 === 1 || count === 1)) fins.push([[s + pace * 0.24, sign * (a + 14)], [s + pace * 0.36, sign * (a + 21)], [s + pace * 0.62, sign * (b + 21)], [s + pace * 0.72, sign * (b + 14)]])
      }
    })
  }
  const block = (x: number, y: number, r: number): Point[] => [[x - r, y - r * 0.5], [x - r * 0.5, y - r], [x + r * 0.5, y - r], [x + r, y - r * 0.5], [x + r, y + r * 0.5], [x + r * 0.5, y + r], [x - r * 0.5, y + r], [x - r, y + r * 0.5]]
  const clamps = [-1, 1].flatMap((sign) => stops.map((x) => block(x, sign * (smooth(x) + 7), 13)))
  const bolts = [-1, 1].flatMap((sign) => stops.map((x) => at([x, sign * (smooth(x) + 7)])))
  const nose = smooth(4) + 7
  const tail = smooth(length - 6) + 7
  const prow = [-1, 1].flatMap((sign): Point[][] => [
    [[-10, sign * (nose - 5)], [-32, sign * (nose - 12)], [-36, sign * (nose - 8)], [-36, sign * (nose + 2)], [-30, sign * (nose + 7)], [-10, sign * (nose + 5)]],
    [[-38, sign * (nose - 13)], [-54, sign * 15], [-54, sign * 7], [-48, sign * 5], [-40, sign * 12], [-28, sign * (nose - 17)]],
  ])
  const stern = [-1, 1].flatMap((sign): Point[][] => [
    [[length + 8, sign * (tail - 6)], [length + 26, sign * (tail - 15)], [length + 36, sign * (tail - 12)], [length + 36, sign * (tail - 3)], [length + 26, sign * (tail + 2)], [length + 8, sign * (tail + 6)]],
    [[length + 28, sign * (tail - 19)], [length + 26, sign * 24], [length + 40, sign * 24], [length + 38, sign * (tail - 16)]],
  ])
  const ribs = hubs.flatMap((x) => {
    const far = smooth(x) - 8
    const count = up ? 5 : 6
    return Array.from({ length: count }, (_, k): Point[] => {
      const a = -far + (2 * far * k) / count + 1.6
      const b = -far + (2 * far * (k + 1)) / count - 1.6
      return [[x - 3, a], [x + 3, a], [x + 5, a + 4], [x + 5, b - 4], [x + 3, b], [x - 3, b], [x - 5, b - 4], [x - 5, a + 4]]
    })
  })
  const under = sections.map((s) => {
    const stops = Array.from({ length: 13 }, (_, k) => s.from + ((s.to - s.from) * k) / 12)
    return line([...stops.map((q): Point => [q, -halfAt(s, q) - 3]), ...stops.reverse().map((q): Point => [q, halfAt(s, q) + 3])])
  })
  const nozzles = [-0.52, -0.2, 0.2, 0.52].map((q): Point[] => [[length + 2, q * half - 9], [length + 13, q * half - 6], [length + 13, q * half + 6], [length + 2, q * half + 9]])
  const heart = at([length + 34, 0])

  const arms = held.flatMap((id) => {
    const spot = placed.find((p) => p.plate.id === id)
    if (!spot) return []
    const [s, c] = spot.middle
    const sign = c < 0 ? -1 : 1
    const hub = stops.reduce((near, x) => (Math.abs(x - s) < Math.abs(near - s) ? x : near), stops[0]!)
    const base: Point = [hub, sign * (smooth(hub) + 7)]
    const bend = Math.max(16, 74 - Math.hypot(base[0] - s, base[1] - c)) * 0.5
    const elbow: Point = [(base[0] + s) / 2 + (hub > s ? bend : -bend) * 0.5, (base[1] + c) / 2 + sign * bend * 0.6]
    const bones = ([[base, elbow], [elbow, [s, c]]] as [Point, Point][]).map(([from, to]) => {
      const [x1, y1] = at(from)
      const [x2, y2] = at(to)
      return { x: x1, y: y1, turn: (Math.atan2(y2 - y1, x2 - x1) * 180) / Math.PI, long: Math.hypot(x2 - x1, y2 - y1) }
    })
    return [{ id, base: at(base), elbow: at(elbow), tip: at([s, c]), bones }]
  })

  const zone = sections.find((s) => s.name === focus)
  const plug = placed.find((p) => p.plate.id === chosen)
  const cables = plug ? wires.flatMap((id) => {
    const end = placed.find((p) => p.plate.id === id)
    if (!end || end === plug) return []
    const [from, to] = [at(plug.middle), at(end.middle)]
    const bow = at([(plug.middle[0] + end.middle[0]) / 2, ((plug.middle[1] + end.middle[1]) / 2) * 0.4])
    return [{ id, to, d: `M${from.map((n) => n.toFixed(1)).join(' ')}Q${bow.map((n) => n.toFixed(1)).join(' ')} ${to.map((n) => n.toFixed(1)).join(' ')}` }]
  }) : []
  const reachTime = 'transform var(--time-reach) var(--ease-reach)'
  const armour = { fill: 'var(--color-armour)', stroke: 'var(--color-rim)', strokeWidth: 0.9, strokeLinejoin: 'round' as const }

  return (
    <svg layer-name="Ship" viewBox={`0 0 ${wide} ${tall}`} style={{ display: 'block', width: '100%', height: 'auto', overflow: 'visible' }}>
      <style>{`
        @keyframes hull-breath { 0%, 100% { opacity: 1 } 50% { opacity: 0.82 } }
        @keyframes hull-halo { 0% { transform: scale(0.8); opacity: 0.7 } 100% { transform: scale(2.1); opacity: 0 } }
        @keyframes hull-plug { from { stroke-dashoffset: 1 } to { stroke-dashoffset: 0 } }
        @media (prefers-reduced-motion: reduce) { .hull-live { animation: none !important } }
      `}</style>
      <g>
        <path layer-name="Frame" d={under.join('')} style={{ fill: 'var(--color-deck)' }} />
        <path layer-name="Engines" d={nozzles.map(line).join('')} style={{ fill: 'var(--color-hull-dim)' }} />
        <g layer-name="Plates">
          {placed.map(({ plate, corners, middle }) => {
            const far = Math.abs(middle[1]) / half
            const bare = plate.state === 'bare'
            const picked = plate.id === chosen
            return (
              <path
                key={plate.id}
                data-plate={plate.id}
                d={line(corners)}
                style={{
                  fill: tones[plate.state] ?? tones.checked,
                  fillOpacity: plate.state === 'checked' ? 1 - 0.42 * far * far : 1,
                  stroke: picked ? 'var(--color-text)' : bare ? 'var(--color-seam)' : 'none',
                  strokeWidth: picked ? 2.4 : 0.8,
                  opacity: zone && plate.area !== zone.name ? 0.4 : 1,
                  transition: 'fill var(--time-move), opacity var(--time-move)',
                }}
              />
            )
          })}
        </g>
        <g layer-name="Symbiote">
          <path layer-name="Ribs" d={ribs.map(line).join('')} style={armour} />
          <path layer-name="Fins" d={fins.map(line).join('')} style={armour} />
          <path layer-name="Rails" d={[...rails, ...prow, ...stern].map(line).join('')} style={armour} />
          <path layer-name="Grooves" d={grooves.map((g) => `M${g.map(say).join('L')}`).join('')} style={{ fill: 'none', stroke: 'var(--color-seam)', strokeWidth: 1.6 }} />
          <path layer-name="Clamps" d={clamps.map(line).join('')} style={armour} />
          <path layer-name="Bolts" d={bolts.map(([x, y]) => `M${x - 4.5} ${y}a4.5 4.5 0 1 0 9 0a4.5 4.5 0 1 0 -9 0`).join('')} style={{ fill: 'var(--color-deck)', stroke: 'var(--color-rim)', strokeWidth: 0.9 }} />
        </g>
        <circle layer-name="Ring" cx={heart[0]} cy={heart[1]} r="21" style={{ ...armour, strokeWidth: 1.4 }} />
        <circle layer-name="Core" className="hull-live" cx={heart[0]} cy={heart[1]} r="10" style={{ fill: 'var(--color-core)', animation: working ? 'hull-breath var(--time-breath) ease-in-out infinite' : 'none', opacity: working ? 1 : 0.45 }} />
        {arms.map((arm) => (
          <g key={arm.id} layer-name="Arm">
            {arm.bones.map((b, k) => (
              <g key={k} style={{ transform: `translate(${b.x}px, ${b.y}px) rotate(${b.turn}deg)`, transition: reachTime }}>
                <path d={`M-3 -4.5L${b.long * 0.46} -6L${b.long * 0.52} 0L${b.long * 0.46} 6L-3 4.5ZM${b.long * 0.5} -4.4L${b.long} -2.6L${b.long} 2.6L${b.long * 0.5} 4.4L${b.long * 0.56} 0Z`} style={armour} />
              </g>
            ))}
            {[arm.base, arm.elbow].map((p, k) => (
              <circle key={k} r="4.6" style={{ ...armour, transform: `translate(${p[0]}px, ${p[1]}px)`, transition: reachTime }} />
            ))}
            <g style={{ transform: `translate(${arm.tip[0]}px, ${arm.tip[1]}px)`, transition: reachTime }}>
              <circle className="hull-live" r="13" style={{ fill: 'none', stroke: 'var(--color-core)', strokeWidth: 1.4, animation: 'hull-halo var(--time-breath) ease-out infinite' }} />
              <circle r="9.5" style={{ ...armour, strokeWidth: 1.2 }} />
              <circle className="hull-live" r="4.8" style={{ fill: 'var(--color-core)', animation: 'hull-breath var(--time-breath) ease-in-out infinite' }} />
            </g>
          </g>
        ))}
        <g key={chosen} layer-name="Cables" style={{ pointerEvents: 'none' }}>
          {cables.map((c) => (
            <g key={c.id}>
              <path d={c.d} style={{ fill: 'none', stroke: 'var(--color-armour)', strokeWidth: 5 }} />
              <path className="hull-live" d={c.d} pathLength={1} style={{ fill: 'none', stroke: 'var(--color-text)', strokeWidth: 1.8, strokeDasharray: 1, animation: 'hull-plug var(--time-reach) var(--ease-move) both' }} />
              <circle cx={c.to[0]} cy={c.to[1]} r="4" style={{ fill: 'var(--color-text)', stroke: 'var(--color-armour)', strokeWidth: 1.6 }} />
            </g>
          ))}
        </g>
        {zone && placed.filter((p) => p.plate.area === zone.name && (up ? p.h : p.w) > p.plate.name.length * 6.6 + 8 && (up ? p.w : p.h) > 17).map((p) => {
          const [x, y] = at(p.middle)
          const pale = p.plate.state === 'bare'
          return (
            <text key={p.plate.id} x={x} y={y} style={{ fill: pale ? 'var(--color-quiet)' : 'var(--color-armour)', fontFamily: 'var(--font-read)', fontSize: 13, fontWeight: 600, textAnchor: 'middle', dominantBaseline: 'central', pointerEvents: 'none' }}>
              {p.plate.name}
            </text>
          )
        })}
      </g>
      {names && sections.map((s, k) => {
        if (zone && s !== zone) return null
        const mid = (s.from + s.to) / 2
        const [x, y] = up ? [centre + half + reach + 34, start + mid] : [start + mid, centre + half + reach + 42 + (zone ? 0 : k % 2) * text * 1.7]
        const [lx, ly] = at([mid, smooth(mid) + 23])
        return (
          <g key={s.name} data-area={s.name} layer-name="Area name" style={{ cursor: 'pointer' }}>
            <path d={up ? `M${lx} ${ly}L${x - 5} ${y}` : `M${lx} ${ly}L${x} ${y - text - 1}`} style={{ stroke: 'var(--color-seam)', strokeWidth: 1, fill: 'none' }} />
            <rect x={up ? x - 6 : x - 50} y={y - 20} width="100" height="40" style={{ fill: 'transparent' }} />
            <text x={x} y={y} style={{ fill: 'var(--color-quiet)', fontFamily: 'var(--font-read)', fontSize: text, fontWeight: 600, textAnchor: up ? 'start' : 'middle', dominantBaseline: 'central' }}>{s.name}</text>
          </g>
        )
      })}
    </svg>
  )
}
