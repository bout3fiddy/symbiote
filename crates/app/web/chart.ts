import type { Facts, Near } from './facts'
import { base, many } from './facts'

export type Spot = { id: string; name: string; x: number; y: number; size: number; state: string; kind: string; label: boolean; share: number; said: string; href: string }
export type Wire = { from: string; to: string; weight: number; traced: boolean }
export type Sky = { nodes: Spot[]; wires: Wire[]; wide: number; tall: number }
type Loose = Omit<Spot, 'x' | 'y'> & { room: number }

const files_max = 80

function apart(loose: Loose[], x: number[], y: number[], wide: number, tall: number, under: (n: Loose) => number): void {
  const half = (n: Loose) => (n.kind === 'area' ? Math.max(n.size + 9, Math.max(n.name.length, n.said.length) * 3.7) : n.size + 3)
  const foot = (n: Loose) => n.size + (n.kind === 'area' ? 9 + (n.said ? 38 : 22) : 3)
  const head = (n: Loose) => n.size + (n.kind === 'area' ? 9 : 3)
  for (let round = 0; round < 80; round += 1) {
    let calm = true
    for (let a = 0; a < loose.length; a += 1) {
      for (let b = a + 1; b < loose.length; b += 1) {
        const [p, q] = [loose[a]!, loose[b]!]
        const over_x = half(p) + half(q) - Math.abs(x[a]! - x[b]!)
        const over_y = y[a]! < y[b]! ? foot(p) + head(q) - (y[b]! - y[a]!) : foot(q) + head(p) - (y[a]! - y[b]!)
        if (over_x <= 0 || over_y <= 0) continue
        calm = false
        const list = over_x < over_y ? x : y
        const push = (Math.min(over_x, over_y) / 2 + 0.5) * (list[a]! <= list[b]! ? -1 : 1)
        list[a]! += push
        list[b]! -= push
      }
    }
    loose.forEach((n, k) => {
      x[k] = Math.max(half(n), Math.min(wide - half(n), x[k]!))
      y[k] = Math.max(head(n), Math.min(tall - n.size - under(n), y[k]!))
    })
    if (calm) break
  }
}

function settle(loose: Loose[], wires: Wire[], wide: number, tall: number): Sky {
  const at = new Map(loose.map((n, k) => [n.id, k]))
  const golden = Math.PI * (3 - Math.sqrt(5))
  const x = loose.map((_, k) => wide / 2 + Math.cos(k * golden) * wide * 0.44 * Math.sqrt((k + 0.5) / loose.length))
  const y = loose.map((_, k) => tall / 2 + Math.sin(k * golden) * tall * 0.42 * Math.sqrt((k + 0.5) / loose.length))
  const pulls = wires.flatMap((w) => {
    const [a, b] = [at.get(w.from), at.get(w.to)]
    return a === undefined || b === undefined ? [] : [[a, b, w.weight] as const]
  })
  const gap = Math.sqrt((wide * tall) / Math.max(1, loose.length))
  const turns = 260
  for (let turn = 0; turn < turns; turn += 1) {
    const heat = (1 - turn / turns) * gap * 0.2 + 0.4
    const dx = x.map((each) => (wide / 2 - each) * 0.5)
    const dy = y.map((each) => (tall / 2 - each) * 0.5 * (wide / tall))
    for (let a = 0; a < loose.length; a += 1) {
      for (let b = a + 1; b < loose.length; b += 1) {
        const [ox, oy] = [x[a]! - x[b]!, y[a]! - y[b]!]
        const far = Math.max(1, Math.hypot(ox, oy))
        const need = loose[a]!.room + loose[b]!.room
        const push = (gap * gap * 0.9) / far + (far < need ? (need - far) * 3 : 0)
        dx[a]! += (ox / far) * push
        dy[a]! += (oy / far) * push
        dx[b]! -= (ox / far) * push
        dy[b]! -= (oy / far) * push
      }
    }
    for (const [a, b, weight] of pulls) {
      const [ox, oy] = [x[b]! - x[a]!, y[b]! - y[a]!]
      const far = Math.max(1, Math.hypot(ox, oy))
      const pull = ((far * far) / gap) * (0.1 + 0.4 * weight)
      dx[a]! += (ox / far) * pull
      dy[a]! += (oy / far) * pull
      dx[b]! -= (ox / far) * pull
      dy[b]! -= (oy / far) * pull
    }
    loose.forEach((_, k) => {
      const far = Math.max(1, Math.hypot(dx[k]!, dy[k]!))
      const step = Math.min(far, heat)
      x[k]! += (dx[k]! / far) * step
      y[k]! += (dy[k]! / far) * step
    })
  }
  const edge = (n: Loose) => n.size + (n.kind === 'area' ? 10 : 3)
  const fit = (list: number[], room: number, under: (n: Loose) => number) => {
    const low = Math.min(...list.map((v, k) => v - edge(loose[k]!)))
    const high = Math.max(...list.map((v, k) => v + edge(loose[k]!)))
    return list.map((v, k) => {
      const n = loose[k]!
      const place = edge(n) + ((v - edge(n) - low) / Math.max(1, high - low - 2 * edge(n))) * (room - 2 * edge(n) - under(n))
      return Math.max(edge(n), Math.min(room - edge(n) - under(n), place))
    })
  }
  const spread = (list: number[]) => {
    const order = list.map((v, k) => [v, k] as const).sort((a, b) => a[0] - b[0])
    const [low, high] = [order[0]?.[0] ?? 0, order.at(-1)?.[0] ?? 1]
    const out = [...list]
    order.forEach(([v, k], place) => (out[k] = 0.55 * ((v - low) / Math.max(1, high - low)) + 0.45 * (place / Math.max(1, order.length - 1))))
    return out.map((v) => v * 1000)
  }
  const under = (n: Loose) => (n.kind === 'area' ? 42 : 18)
  const across = fit(spread(x), wide, () => 0)
  const down = fit(spread(y), tall, under)
  apart(loose, across, down, wide, tall, under)
  const held: [number, number, number, number][] = []
  const nodes = loose.map((n, k) => {
    const half = n.name.length * 3.8
    const mid = Math.max(half, Math.min(wide - half, across[k]!))
    const top = down[k]! + n.size + 4
    const box: [number, number, number, number] = [mid - half, top, mid + half, top + 16]
    const free = n.label && held.every((h) => box[2] < h[0] || box[0] > h[2] || box[3] < h[1] || box[1] > h[3])
    if (free) held.push(box)
    return { ...n, x: across[k]!, y: down[k]!, label: n.kind === 'area' || free }
  })
  return { nodes, wires, wide, tall }
}

const plain = (state: string, checks: number) => (state === 'working' ? (checks ? 'checked' : 'bare') : state)

export function sky_of_areas(facts: Facts, wide: number, tall: number): Sky {
  const top = Math.max(1, ...facts.stations.map((a) => a.lines))
  const most = Math.max(wide < 600 ? 26 : 44, 1)
  const loose = facts.stations.map((a): Loose => {
    const size = Math.max(12, most * Math.sqrt(a.lines / top))
    return { id: a.name, name: a.name, size, room: size + 34, state: 'checked', share: a.lines_checked / Math.max(1, a.lines), said: a.open ? many(a.open, 'open bug') : '', kind: 'area', label: true, href: `#/code/${encodeURIComponent(a.name)}` }
  })
  const strong = Math.max(1, ...facts.roads.map((r) => r.pull))
  const wires = facts.roads.slice(0, 2 * facts.stations.length).map((r) => ({ from: r.from, to: r.to, weight: r.pull / strong, traced: r.traced > 0 }))
  return settle(loose, wires, wide, tall)
}

export function sky_of_files(facts: Facts, area: string, wide: number, tall: number): Sky {
  const narrow = wide < 600
  const inside = facts.files.filter((f) => f.area === area).sort((a, b) => Number(b.open > 0) - Number(a.open > 0) || b.lines - a.lines).slice(0, narrow ? files_max / 2 : files_max)
  const own = new Set(inside.map((f) => f.path))
  const top = Math.max(1, ...inside.map((f) => f.lines))
  const loose: Loose[] = inside.map((f, k) => {
    const label = k < (narrow ? 12 : 30)
    const size = Math.max(3.5, (narrow ? 9 : 13) * Math.sqrt(f.lines / top))
    return { id: f.path, name: base(f.path), size, room: size + (k < 14 ? 16 : 6), state: plain(f.state, f.checks), share: 1, said: '', kind: 'file', label, href: `#/file/${encodeURIComponent(f.path)}` }
  })
  const kept = new Map<string, Wire>()
  for (const f of inside) {
    for (const n of (facts.near.get(f.path) ?? []).filter((each) => own.has(each.path)).slice(0, 3)) {
      const [from, to] = [f.path, n.path].sort() as [string, string]
      kept.set(`${from}\n${to}`, { from, to, weight: Math.min(1, n.pull / 6), traced: n.traced > 0 })
    }
  }
  const wires = [...kept.values()]
  return settle(loose, wires, wide, tall)
}

export function sky_of_one(facts: Facts, path: string, near: Near[], wide: number, tall: number): Sky {
  const file = facts.by_path.get(path)
  const shown = near.slice(0, wide < 600 ? 8 : 12)
  const turn = (k: number) => -Math.PI / 2 + ((k + 0.5) / shown.length) * Math.PI * 2
  const strong = Math.max(1, ...shown.map((n) => n.pull))
  const order = shown.map((_, k) => (k % 2 ? shown.length - 1 - (k >> 1) : k >> 1))
  const narrow = wide < 600
  const rows = Math.ceil(shown.length / 2)
  const spot = (k: number) => {
    if (!narrow) return { x: wide / 2 + Math.cos(turn(order[k]!)) * (wide / 2 - 90), y: tall / 2 - 8 + Math.sin(turn(order[k]!)) * (tall / 2 - 34) }
    const row = k >> 1
    const bow = Math.sin(((row + 0.5) / rows) * Math.PI) * 14
    return { x: k % 2 ? wide - 78 + bow : 78 - bow, y: 14 + ((row + 0.5) / rows) * (tall - 40) }
  }
  const nodes = shown.map((n, k): Spot => {
    const f = facts.by_path.get(n.path)!
    return {
      id: n.path, name: base(n.path), kind: 'file', label: true, href: `#/file/${encodeURIComponent(n.path)}`, state: plain(f.state, f.checks), share: 1, said: '', size: 9,
      ...spot(k),
    }
  })
  if (file) nodes.push({ id: path, name: base(path), kind: 'file', label: true, href: '', state: plain(file.state, file.checks), share: 1, said: '', size: 15, x: wide / 2, y: tall / 2 - 8 })
  return { nodes, wires: shown.map((n) => ({ from: path, to: n.path, weight: n.pull / strong, traced: n.traced > 0 })), wide, tall }
}
