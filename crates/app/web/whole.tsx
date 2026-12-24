import type { ComponentChildren } from 'preact'
import { useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks'
import type { Facts, Rated } from './facts'
import { base, stage_of } from './facts'
import { Area, Diagram } from './parts'
import { plan_of } from './plan'

export function Wide({ children }: { children: (wide: number) => ComponentChildren }) {
  const box = useRef<HTMLDivElement>(null)
  const [wide, measure] = useState(0)
  useLayoutEffect(() => {
    const read = () => measure(Math.floor(box.current?.clientWidth ?? 0))
    const watch = new ResizeObserver(read)
    watch.observe(box.current!)
    read()
    return () => watch.disconnect()
  }, [])
  return <div class="wide-box" ref={box}>{wide > 0 && children(wide)}</div>
}

export type Held = Map<string, { bugs: number; files: { id: string; name: string; size: number; state: string; stage: string }[] }>

export function files_in(facts: Facts, area: string) {
  const stages = new Map(facts.going.map((run) => [run.file, stage_of(run)]))
  const state = (f: Rated) => (f.state === 'fixed' ? 'checked' : f.state)
  return facts.files.filter((f) => f.area === area).map((f) => ({ id: f.path, name: base(f.path), size: Math.max(16, f.lines), state: state(f), stage: stages.get(f.path) ?? '' }))
}

export function Whole({ facts, wide, chosen = '', lit = [], held }: { facts: Facts; wide: number; chosen?: string; lit?: string[]; held?: Held }) {
  const narrow = wide < 660
  const tall = wide < 900 ? 620 : 600
  const plan = useMemo(() => (narrow ? null : plan_of(facts.stations, facts.uses, wide, tall)), [facts.yard.map, wide])
  const shown = useMemo<Held>(() => held ?? new Map(facts.stations.map((s) => [s.name, { bugs: s.open, files: files_in(facts, s.name) }])), [facts, held])
  if (!plan) {
    const size = Math.floor((wide - 12) / 3)
    const order = [...facts.stations].sort((a, b) => shown.get(b.name)!.bugs - shown.get(a.name)!.bugs || b.lines - a.lines)
    return <div class="areas">{order.map((s) => <Area key={s.name} small name={s.name} {...shown.get(s.name)!} wide={size} tall={size} lit={lit} />)}</div>
  }
  const areas = plan.seats.map((s) => ({ ...s, ...shown.get(s.name)! }))
  return <Diagram wide={wide} tall={tall} areas={areas} pipes={plan.pipes} heads={plan.heads} chosen={chosen} lit={lit} />
}
