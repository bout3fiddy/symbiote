import type { ComponentChildren } from 'preact'
import { useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks'
import type { Facts, Rated } from './facts'
import { base } from './facts'
import type { Shown } from './care'
import { Area, Diagram } from './parts'
import { plan_of } from './plan'
import { planned, size_in } from './still'

export function Wide({ children }: { children: (wide: number) => ComponentChildren }) {
  const box = useRef<HTMLDivElement>(null)
  const [wide, measure] = useState(0)
  useLayoutEffect(() => {
    const read = () => box.current && measure(Math.floor(box.current.clientWidth))
    const watch = new ResizeObserver(() => requestAnimationFrame(read))
    watch.observe(box.current!)
    read()
    return () => watch.disconnect()
  }, [])
  return <div class="wide-box" ref={box}>{wide > 0 && children(wide)}</div>
}

export type Held = Map<string, { bugs: number; files: { id: string; name: string; size: number; state: string }[] }>

export function files_in(facts: Facts, area: string) {
  const state = (f: Rated) => (f.state === 'fixed' ? 'checked' : f.state)
  return facts.files.filter((f) => f.area === area).map((f) => ({ id: f.path, name: base(f.path), size: size_in(facts.yard.project, f), state: state(f) }))
}

type Spot = { name: string; x: number; y: number; w: number; h: number }

const cramped = (w: number, h: number) => Math.max(84 / w, 44 / h)

function split(list: { name: string; lines: number }[], x: number, y: number, w: number, h: number): Spot[] {
  if (list.length < 2) return list.map(({ name }) => ({ name, x, y, w, h }))
  const sum = (some: typeof list) => some.reduce((all, each) => all + each.lines, 0)
  const near = (k: number) => Math.abs(sum(list.slice(0, k)) - sum(list) / 2)
  const cut = list.slice(1).reduce((best, _, k) => (near(k + 1) < near(best) ? k + 1 : best), 1)
  const [one, two, share] = [list.slice(0, cut), list.slice(cut), sum(list.slice(0, cut)) / sum(list)]
  const beside = Math.max(cramped(w * share, h), cramped(w * (1 - share), h)) < Math.max(cramped(w, h * share), cramped(w, h * (1 - share)))
  return beside ? [...split(one, x, y, w * share, h), ...split(two, x + w * share, y, w * (1 - share), h)] : [...split(one, x, y, w, h * share), ...split(two, x, y + h * share, w, h * (1 - share))]
}

export function Ground({ facts, shown, wide, tall, worst }: { facts: Facts; shown: Shown[]; wide: number; tall: number; worst: string }) {
  const small = wide < 660
  const between = small ? 6 : 12
  return (
    <div class="ground" style={{ height: tall }}>
      {split(facts.stations, 0, 0, wide + between, tall + between).map(({ name, x, y, w, h }) => (
        <div key={name} class="plot" style={{ left: x, top: y }}>
          <Area small={small} worst={worst} name={name} bugs={facts.stations.find((s) => s.name === name)!.open} files={shown.filter(({ file }) => file.area === name).map(({ file, state }) => ({ id: file.path, name: base(file.path), size: size_in(facts.yard.project, file), state }))} wide={Math.floor(w - between)} tall={Math.floor(h - between)} />
        </div>
      ))}
    </div>
  )
}

export function Whole({ facts, wide, chosen = '', lit = [], held }: { facts: Facts; wide: number; chosen?: string; lit?: string[]; held?: Held }) {
  const narrow = wide < 660
  const tall = wide < 900 ? 620 : 600
  const plan = useMemo(() => (narrow ? null : planned(facts.yard.project, `${wide} ${facts.stations.map(({ name }) => name).sort().join()}`, () => plan_of(facts.stations, facts.uses, wide, tall))), [facts.stations, wide])
  const shown = useMemo<Held>(() => held ?? new Map(facts.stations.map((s) => [s.name, { bugs: s.open, files: files_in(facts, s.name) }])), [facts, held])
  if (!plan) {
    const size = Math.floor((wide - 12) / 3)
    const order = [...facts.stations].sort((a, b) => shown.get(b.name)!.bugs - shown.get(a.name)!.bugs || b.lines - a.lines)
    return <div class="areas">{order.map((s) => <Area key={s.name} small name={s.name} {...shown.get(s.name)!} wide={size} tall={size} lit={lit} />)}</div>
  }
  const areas = plan.seats.map((s) => ({ ...s, ...shown.get(s.name)! }))
  return <Diagram wide={wide} tall={tall} areas={areas} pipes={plan.pipes} heads={plan.heads} chosen={chosen} lit={lit} />
}
