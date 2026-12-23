import type { Use } from './facts'

export type Seat = { name: string; row: number; x: number; y: number; w: number; h: number }
export type Pipe = { d: string; width: number; tone: string }
export type Plan = { seats: Seat[]; pipes: Pipe[]; heads: string[]; wide: number; tall: number }
type Size = { name: string; lines: number }
type Run = { key: string; to: Seat; down: boolean; left: boolean; lane: number; out: { seat: Seat; count: number; x: number }[]; x: number; side: number; count: number }

const gap = 26
const inset = 28
const step = 18
const least = 0.05

export function strongest(uses: Use[]): Use[] {
  const count = new Map(uses.map((u) => [`${u.from}\n${u.to}`, u.count]))
  const top = Math.max(1, ...uses.map((u) => u.count))
  const net = uses.filter((u) => {
    const back = count.get(`${u.to}\n${u.from}`) ?? 0
    return u.count >= least * top && (u.count > back || (u.count === back && u.from < u.to))
  })
  const kept = new Map<string, Use[]>()
  for (const use of net) {
    const own = kept.get(use.from) ?? []
    if (own.length < 2) kept.set(use.from, [...own, use])
  }
  return [...kept.values()].flat()
}

function rows_of(areas: Size[], uses: Use[]): string[][] {
  const names = areas.map((a) => a.name)
  const many = names.length >= 6 ? 3 : names.length >= 3 ? 2 : 1
  const whole = areas.reduce((sum, a) => sum + a.lines, 0) || 1
  const wires = uses.map((u) => [names.indexOf(u.from), names.indexOf(u.to), u.count] as const)
  const heavy = uses.reduce((sum, u) => sum + u.count, 0) || 1
  const row = names.map(() => 0)
  let best = Infinity
  let kept = [...row]
  for (let code = 0; code < many ** names.length; code += 1) {
    let left = code
    const share = [0, 0, 0]
    const count = [0, 0, 0]
    for (let k = 0; k < names.length; k += 1) {
      row[k] = left % many
      left = Math.floor(left / many)
      share[row[k]!]! += areas[k]!.lines / whole
      count[row[k]!]! += 1
    }
    let cost = 0
    for (let k = 0; k < many; k += 1) cost += (count[k] === 0 ? 100 : 0) + 10 * Math.max(0, count[k]! - 5) + 2 * Math.max(0, share[k]! - 0.62) + 0.05 * Math.abs(share[k]! - 1 / many)
    for (const [from, to, times] of wires) {
      const fall = row[to]! - row[from]!
      cost += (times / heavy) * (fall < 0 ? 3 : fall === 0 ? 0.55 : fall === 1 ? 0 : 0.12)
    }
    if (cost < best) [best, kept] = [cost, [...row]]
  }
  return Array.from({ length: many }, (_, r) => names.filter((_, k) => kept[k] === r)).filter((each) => each.length > 0)
}

const orders = (list: string[]): string[][] => (list.length < 2 ? [list] : list.flatMap((each, k) => orders([...list.slice(0, k), ...list.slice(k + 1)]).map((rest) => [each, ...rest])))

function lined(rows: string[][], areas: Size[], uses: Use[]): string[][] {
  const lines = new Map(areas.map((a) => [a.name, a.lines]))
  const whole = areas.reduce((sum, a) => sum + a.lines, 0) || 1
  return rows.map((row) => {
    if (row.length > 6) return row
    const cost = (list: string[]) => {
      const apart = uses.reduce((sum, u) => {
        const [a, b] = [list.indexOf(u.from), list.indexOf(u.to)]
        return a < 0 || b < 0 ? sum : sum + 10 * u.count * (Math.abs(a - b) - 1)
      }, 0)
      return apart - list.reduce((sum, name, k) => sum + (Math.min(k, list.length - 1 - k) * lines.get(name)!) / whole, 0)
    }
    return orders(row).map((list) => ({ list, cost: cost(list) })).reduce((a, b) => (b.cost < a.cost ? b : a)).list
  })
}

function seated(rows: string[][], areas: Size[], wide: number): Seat[] {
  const lines = new Map(areas.map((a) => [a.name, a.lines]))
  return rows.flatMap((row, r) => {
    const cut = r > 0 && r < rows.length - 1 ? inset : 0
    const room = wide - 2 * cut - gap * (row.length - 1)
    const low = room * Math.min(1 / row.length, row.length > 4 ? 0.12 : 0.15)
    const sum = row.reduce((all, name) => all + lines.get(name)!, 0) || 1
    let x = cut
    return row.map((name): Seat => {
      const w = low + ((room - low * row.length) * lines.get(name)!) / sum
      x += w + gap
      return { name, row: r, x: x - w - gap, y: 0, w, h: 0 }
    })
  })
}

const covers = (x: number, s: Seat) => x >= s.x + 4 && x <= s.x + s.w - 4
const within = (x: number, s: Seat) => x >= s.x + 18 && x <= s.x + s.w - 18

function runs_of(seats: Seat[], uses: Use[], wide: number): Run[] {
  const at = new Map(seats.map((s) => [s.name, s]))
  const runs = new Map<string, Run>()
  const ports = new Map<string, number>()
  const leaving = uses.map((u) => ({ use: u, from: at.get(u.from)!, to: at.get(u.to)! })).filter((e) => e.from && e.to && (e.from.row !== e.to.row || Math.abs(seats.indexOf(e.from) - seats.indexOf(e.to)) > 1))
  const far = (from: Seat, to: Seat) => Math.abs(from.row - to.row) > 1
  const side = (s: Seat) => s.x + s.w / 2 < wide / 2
  const aim = (e: (typeof leaving)[number]) => (far(e.from, e.to) ? (side(e.from) ? -wide : 2 * wide) : e.to.x + e.to.w / 2)
  for (const e of leaving.sort((a, b) => aim(a) - aim(b))) {
    const down = e.to.row >= e.from.row
    const edge = `${e.from.name}\n${down}`
    const all = leaving.filter((o) => o.from === e.from && o.to.row >= o.from.row === down).length
    const nth = ports.get(edge) ?? 0
    ports.set(edge, nth + 1)
    const x = e.from.x + (e.from.w * (nth + 1)) / (all + 1)
    const [skip, straight] = [far(e.from, e.to), !far(e.from, e.to) && e.from.row !== e.to.row && within(x, e.to)]
    const left = skip ? side(e.from) : x < e.to.x + e.to.w / 2
    const key = straight ? `${e.from.name}\n${e.to.name}` : `${e.to.name}\n${down}\n${left}\n${skip}\n${e.from.row}`
    const lane = down ? e.from.row : e.from.row - 1
    const run = runs.get(key) ?? { key, to: e.to, down: e.from.row === e.to.row ? false : down, left, lane, out: [], x: straight ? x : skip && covers(left ? 10 : wide - 10, e.to) ? (left ? 10 : wide - 10) : left ? e.to.x + 26 : e.to.x + e.to.w - 26, side: skip ? (left ? 10 : wide - 10) : -1, count: 0 }
    run.out.push({ seat: e.from, count: e.use.count, x })
    run.count += e.use.count
    runs.set(key, run)
  }
  const all = [...runs.values()]
  for (const run of all) {
    if (run.side >= 0 || flat(run)) continue
    const taken = all.filter((r) => r !== run && r.lane === run.lane).flatMap((r) => [r.x, ...r.out.map((o) => o.x)])
    for (let tries = 0; tries < 6 && taken.some((x) => Math.abs(x - run.x) < 20); tries += 1) run.x += run.left ? 22 : -22
  }
  return all
}

const turn_of = (run: Run) => (run.side < 0 ? run.x : run.side)
const jogs = (runs: Run[], lane: number, down: boolean) => Number(runs.some((r) => r.side >= 0 && r.side !== r.x && r.down === down && r.to.row === (down ? lane + 1 : lane)))
const flat = (run: Run) => run.out.length === 1 && Math.abs(run.out[0]!.x - run.x) < 1
const span = (run: Run) => [Math.min(turn_of(run), ...run.out.map((o) => o.x)), Math.max(turn_of(run), ...run.out.map((o) => o.x))] as const

function tracks(runs: Run[], lane: number): Map<Run, number> {
  const every = runs.filter((r) => r.lane === lane && !flat(r)).sort((a, b) => b.count - a.count)
  const [list, rest] = [every.slice(0, 6), every.slice(6)]
  const cost = (order: Run[]) => {
    let sum = 0
    order.forEach((a, high) => order.forEach((b, low) => {
      if (low <= high) return
      const [from, to] = span(b)
      const [start, end] = span(a)
      sum += b.out.filter((o) => (b.down ? o.x > start && o.x < end : false)).length + (a.down ? Number(turn_of(a) > from && turn_of(a) < to) : a.out.filter((o) => o.x > from && o.x < to).length) + (b.down ? 0 : Number(turn_of(b) > start && turn_of(b) < end))
    }))
    return sum
  }
  let best = list
  for (const names of orders(list.map((_, k) => String(k)))) {
    const order = names.map((k) => list[Number(k)]!)
    if (cost(order) < cost(best)) best = order
  }
  const held = new Map<Run, number>()
  for (const run of [...best, ...rest]) {
    const [from, to] = span(run)
    const above = [...held].filter(([each]) => span(each)[0] < to + 20 && span(each)[1] > from - 20).map(([, k]) => k)
    held.set(run, Math.max(-1, ...above) + 1)
  }
  return held
}

function drawn(runs: Run[], track: Map<Run, number>, seats: Seat[], thick: (n: number) => number): Pick<Plan, 'pipes' | 'heads'> {
  const pipes: Pipe[] = []
  const heads: string[] = []
  const flats: { y: number; from: number; to: number; run: Run }[] = []
  const stems: { x: number; from: number; to: number; width: number; run: Run }[] = []
  const foot = (row: number) => Math.max(...seats.filter((s) => s.row === row).map((s) => s.y + s.h))
  for (const run of runs) {
    const width = thick(run.count * (run.out.length > 1 ? 0.75 : 1))
    const end = run.down ? run.to.y - 3 : run.to.y + run.to.h + 3
    const back = run.down ? -1 : 1
    const size = Math.max(6, width / 2 + 4.5)
    heads.push(`M${(run.x - size).toFixed(1)} ${(end + back * size * 1.25).toFixed(1)}H${(run.x + size).toFixed(1)}L${run.x.toFixed(1)} ${end.toFixed(1)}Z`)
    const y = foot(run.lane) + step * (1 + jogs(runs, run.lane, false) + (track.get(run) ?? 0))
    for (const o of run.out) stems.push({ x: o.x, from: run.lane === o.seat.row ? o.seat.y + o.seat.h : o.seat.y, to: flat(run) ? end + back * 6 : y, width: thick(o.count), run })
    if (flat(run)) continue
    const [from, to] = span(run)
    flats.push({ y, from, to, run })
    const turn = turn_of(run)
    const jog = turn === run.x ? '' : `V${(end + back * 16).toFixed(1)}H${run.x.toFixed(1)}`
    if (turn !== run.x) flats.push({ y: end + back * 16, from: Math.min(turn, run.x), to: Math.max(turn, run.x), run })
    if (turn === run.x) stems.push({ x: turn, from: y, to: end + back * 6, width, run })
    pipes.push({ d: `M${(from === turn ? to : from).toFixed(1)} ${y.toFixed(1)}H${turn.toFixed(1)}${jog}V${(end + back * 6).toFixed(1)}`, width, tone: 'pipe' })
  }
  for (const s of stems) {
    const d = `M${s.x.toFixed(1)} ${s.from.toFixed(1)}V${s.to.toFixed(1)}`
    for (const f of flats.filter((each) => each.run !== s.run && s.x > each.from + 4 && s.x < each.to - 4 && (each.y - s.from) * (each.y - s.to) < 0)) pipes.push({ d: `M${s.x.toFixed(1)} ${f.y - 8}V${f.y + 8}`, width: s.width + 7, tone: 'gap' })
    pipes.push({ d, width: s.width, tone: 'pipe' })
  }
  return { pipes, heads }
}

export function plan_of(areas: Size[], all: Use[], wide: number, tall: number): Plan {
  const uses = strongest(all)
  const rows = lined(rows_of(areas, uses), areas, uses)
  const seats = seated(rows, areas, wide)
  const runs = runs_of(seats, uses, wide)
  const lanes = rows.slice(1).map((_, k) => tracks(runs, k))
  const last = tracks(runs, rows.length - 1)
  const heights = lanes.map((lane, k) => 24 + step * (Math.max(1, ...[...lane.values()].map((each) => each + 1)) + jogs(runs, k, true) + jogs(runs, k, false)))
  const under = last.size ? 12 + step * Math.max(...[...last.values()].map((k) => k + 1)) : 0
  const room = tall - heights.reduce((sum, h) => sum + h, 0) - under
  const whole = areas.reduce((sum, a) => sum + a.lines, 0) || 1
  const low = 0.6 / rows.length
  let y = 0
  rows.forEach((_, r) => {
    const own = seats.filter((s) => s.row === r)
    const share = own.reduce((sum, s) => sum + areas.find((a) => a.name === s.name)!.lines, 0) / whole
    const h = room * (low + (1 - low * rows.length) * share)
    for (const s of own) [s.y, s.h] = [y, h]
    y += h + (heights[r] ?? 0)
  })
  const top = Math.max(1, ...uses.map((u) => u.count))
  const thick = (n: number) => 2 + 7 * Math.min(1, n / top)
  const { pipes, heads } = drawn(runs, new Map([...lanes, last].flatMap((lane) => [...lane])), seats, thick)
  for (const use of uses) {
    const [a, b] = [seats.find((s) => s.name === use.from), seats.find((s) => s.name === use.to)]
    if (!a || !b || a.row !== b.row || Math.abs(seats.indexOf(a) - seats.indexOf(b)) !== 1) continue
    const way = b.x > a.x ? 1 : -1
    const [from, to, mid] = [way > 0 ? a.x + a.w : a.x, way > 0 ? b.x - 3 : b.x + b.w + 3, a.y + a.h / 2]
    const size = Math.max(6, thick(use.count) / 2 + 4)
    pipes.push({ d: `M${from.toFixed(1)} ${mid.toFixed(1)}H${(to - way * 6).toFixed(1)}`, width: thick(use.count), tone: 'pipe' })
    heads.push(`M${(to - way * size * 1.2).toFixed(1)} ${(mid - size).toFixed(1)}V${(mid + size).toFixed(1)}L${to.toFixed(1)} ${mid.toFixed(1)}Z`)
  }
  return { seats, pipes, heads, wide, tall }
}
