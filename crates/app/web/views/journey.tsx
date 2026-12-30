import type { ComponentChildren } from 'preact'
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks'
import { changed_in, use_changes } from '../changes'
import type { Facts } from '../facts'
import { action_of, base, many, since, span, stage_of, step_names, tries } from '../facts'
import { severity_of } from '../health'
import { look_of } from '../crew'
import { to_inside } from '../links'
import { use_live } from '../live'
import { place_of, said_of } from '../moves'
import { Agent, Passenger, Words } from '../parts'
import type { BugRow, Run, Step } from '../store'
import type { Sheet } from './desk'
import { Desk, first_of, room_in, use_sheets, visits_of } from './desk'
import { Press } from './press'
import { use_told } from './shared'

type Tag = { nr: number; x: number; y: number }

const steps_most = 12
const [step_least, sooner_wide] = [64, 40]
const [inset, inset_small] = [42, 20]
const small_under = 700
const walk_ms = 1100
const bugs_most = 8
const refused = new Set(['rejected', 'checks_failed', 'did_not_fail', 'inconsistent', 'invalid_probe', 'no_valid_edit', 'failed', 'wrong_invariant'])
const thinks = new Set(['hunt', 'repair', 'review'])
const cut_short = new Set(['error', 'interrupted', 'reconciled'])

function bugs_of(facts: Facts, run: Run): BugRow[] {
  const by_id = new Map(facts.yard.rows.map((row) => [row.id, row]))
  return [run.id, ...(run.with ?? [])].flatMap((id) => by_id.get(facts.yard.runs.get(id)?.row ?? 0) ?? [])
}

const tone_of = ({ result, ms }: Step) => (ms === null || result === 'pending' ? 'now' : refused.has(result) ? 'bad' : cut_short.has(result) ? 'cut' : 'good')
const word_of = { now: 'at work', bad: 'turned down', cut: 'cut short', good: 'done' }

function Life({ run, now, wide }: { run: Run; now: number; wide: number }) {
  const all = tries(run).filter(({ action, started_ms }) => step_names[action] && started_ms <= now)
  const shown = all.slice(-Math.max(3, Math.min(steps_most, Math.floor((wide - sooner_wide) / step_least))))
  const more = all.length - shown.length
  return (
    <ol class="life" style={{ gridTemplateColumns: `repeat(${shown.length}, minmax(0, 1fr))` }} aria-label="Its life so far">
      {shown.map((step, k) => {
        const is_open = step.ms === null || step.started_ms + step.ms > now
        const tone = is_open ? 'now' : tone_of(step)
        const name = step_names[step.action]!
        const took = span(is_open ? now - step.started_ms : step.ms ?? 0)
        return (
          <li key={step.started_ms} data-tone={tone} title={`${name}, ${word_of[tone]}, ${took}`}>
            <span class="then"><Agent size={28} does={name} wears={name} seed={k} /></span>
            <i />
            <Words kind="small" firm tone={tone === 'now' ? 'work' : tone === 'bad' ? 'bug' : 'ink'} cut>{name}</Words>
            <Words kind="small" tone="quiet" cut>{took}</Words>
          </li>
        )
      })}
      {more > 0 && <li class="sooner"><Words kind="small" firm tone="quiet">{`+${more}`}</Words></li>}
    </ol>
  )
}

function Numbered({ sheets, children }: { sheets: Sheet[]; children: ComponentChildren }) {
  const own = useRef<HTMLDivElement>(null)
  const [tags, put] = useState<Tag[]>([])
  const read = () => {
    const home = own.current!.getBoundingClientRect()
    const seen = new Set<string>()
    const next = sheets.flatMap(({ place, nr }): Tag[] => {
      const tile = place && !seen.has(place) ? own.current!.querySelector(`[data-file="${CSS.escape(place)}"]`) : null
      seen.add(place)
      if (!tile) return []
      const box = tile.getBoundingClientRect()
      return [{ nr, x: Math.round(box.left - home.left), y: Math.round(box.top - home.top) }]
    })
    put((old) => (JSON.stringify(old) === JSON.stringify(next) ? old : next))
  }
  const latest = useRef(read)
  latest.current = read
  useLayoutEffect(() => read())
  useLayoutEffect(() => {
    const watch = new ResizeObserver(() => requestAnimationFrame(() => (own.current ? latest.current() : undefined)))
    watch.observe(own.current!)
    return () => watch.disconnect()
  }, [])
  return <div class="numbered" ref={own}>{children}{tags.map(({ nr, x, y }) => <b key={nr} class="tag" style={{ transform: `translate(${x}px, ${y}px)` }}>{nr}</b>)}</div>
}

export function Journey({ facts, run, now, is_past, close, chart }: { facts: Facts; run: Run; now: number; is_past: boolean; close: () => void; chart: (ids: number[], lit: string[], at?: string, does?: string) => ComponentChildren }) {
  const live = use_live(facts).get(run.id)
  const own = useRef<HTMLElement>(null)
  useEffect(() => own.current!.scrollIntoView({ block: own.current!.clientWidth < small_under ? 'start' : 'nearest', behavior: 'smooth' }), [])
  const [wide, measure] = useState(0)
  useLayoutEffect(() => {
    const read = () => own.current && measure(own.current.clientWidth - 2 * (own.current.clientWidth < small_under ? inset_small : inset))
    const watch = new ResizeObserver(() => requestAnimationFrame(read))
    watch.observe(own.current!)
    read()
    return () => watch.disconnect()
  }, [])
  const done = is_past ? [] : visits_of(live?.past ?? [], facts)
  const visits = done.length || is_past ? done : [first_of(run.file, facts)]
  const sheets = use_sheets(visits, facts, room_in(wide), since(run))
  const told = use_told(run)
  const text = use_changes(facts.going.includes(run) ? [run.id] : []).get(run.id) ?? ''
  const changes = useMemo(() => changed_in(text), [text])
  const bugs = bugs_of(facts, run)
  const step = stage_of(run)
  const does = live && !is_past ? look_of(live.now.verb, step) : step
  const [held, hold] = useState('')
  const [plays, play] = useState(false)
  const found = visits.findIndex(({ key }) => key === held)
  const spot = found < 0 ? visits.length - 1 : found
  const is_back = found >= 0 && found < visits.length - 1
  const turn = (to: number) => {
    play(false)
    hold(to < visits.length - 1 ? visits[to]!.key : '')
  }
  const start = () => {
    if (!plays && !is_back) hold(visits[0]?.key ?? '')
    play(!plays && visits.length > 1)
  }
  useEffect(() => {
    if (!plays) return
    const next = setTimeout(() => {
      hold(spot + 1 < visits.length - 1 ? visits[spot + 1]!.key : '')
      if (spot + 1 >= visits.length - 1) play(false)
    }, walk_ms)
    return () => clearTimeout(next)
  }, [plays, held])
  const visit = is_back ? visits[spot] : undefined
  const there = visit && (visits.slice(0, spot + 1).reverse().map(({ row }) => place_of(row, facts.by_path)).find(Boolean) ?? run.file)
  const seen = visit ? look_of(visit.hop.verb, step) : does
  const known = sheets.map(({ place }) => place).filter((path) => facts.by_path.has(path))
  const lit = known.length ? [...new Set(known)] : [run.file]
  return (
    <>
      <section class="journey" data-twig="" ref={own}>
        <div class="who">
          <Agent size={44} does={seen} wears={step} seed={run.id} />
          <div><Words kind="title" cut>{base(run.file)}</Words><Words kind="small" tone="work" cut>{visit ? visit.says : live && !is_past ? said_of(live.now) : !is_past && thinks.has(action_of(run)) ? 'Thinking' : step}</Words></div>
          {bugs.length > 0 && <span class="frame" title={many(bugs.length, 'bug')} style={{ gridTemplateColumns: `repeat(${Math.min(bugs.length, bugs_most)}, 14px)` }}>{bugs.slice(0, bugs_most).map((row) => <Passenger key={row.id} size={14} harm={severity_of(row.harm)} seed={row.id} />)}</span>}
          {!is_past && <span class="again"><Press icon={plays ? 'pause' : 'play'} says={plays ? 'Pause' : 'Replay what it did'} off={visits.length < 2} press={start} /><Press icon="now" says="Back to now" off={!is_back} press={() => turn(visits.length)} /></span>}
          <a class="link" href={to_inside('run', run.id)}><Words kind="small" firm>Code</Words></a>
          <Press icon="close" says="Show every agent" press={close} />
        </div>
        {wide > 0 && <Life run={run} now={now} wide={wide} />}
        {!is_past && wide > 0 && <div class="in-step"><Desk facts={facts} visits={visits} sheets={sheets} at={spot} head={told?.run.run.base.head ?? ''} changes={changes} does={seen} wears={step} seed={run.id} wide={wide} /></div>}
      </section>
      <Numbered sheets={sheets}>{chart([run.id], lit, there, seen)}</Numbered>
    </>
  )
}
