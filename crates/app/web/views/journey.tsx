import type { ComponentChildren } from 'preact'
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { base, many, span, stage_of, step_names, tries } from '../facts'
import { severity_of } from '../health'
import { look_of } from '../crew'
import { to_inside } from '../links'
import type { Live } from '../live'
import { use_live } from '../live'
import type { Verb } from '../moves'
import { place_of, said_of } from '../moves'
import { Agent, Passenger, Words } from '../parts'
import type { BugRow, Run, Step } from '../store'
import { Wide } from '../whole'
import { Press } from './press'

type Visit = { key: string; row: string; verb: Verb; says: string; count: number; failed: boolean }
type Lane = { id: string; name: string; place: string; nr: number }
type Tag = { nr: number; x: number; y: number }

const steps_most = 12
const lanes_most = 7
const visits_most = 28
const walk_ms = 650
const [lane_high, lane_top] = [44, 20]
const bugs_most = 8
const names_wide = 176
const [mark_least, mark_most] = [12, 40]
const verbs: { verb: Verb; name: string }[] = [{ verb: 'Reading', name: 'Read' }, { verb: 'Searching', name: 'Search' }, { verb: 'Writing', name: 'Write' }, { verb: 'Testing', name: 'Test' }]
const refused = new Set(['rejected', 'checks_failed', 'did_not_fail', 'inconsistent', 'invalid_probe', 'no_valid_edit', 'failed', 'wrong_invariant'])
const cut_short = new Set(['error', 'interrupted', 'reconciled'])

function bugs_of(facts: Facts, run: Run): BugRow[] {
  const by_id = new Map(facts.yard.rows.map((row) => [row.id, row]))
  return [run.id, ...(run.with ?? [])].flatMap((id) => by_id.get(facts.yard.runs.get(id)?.row ?? 0) ?? [])
}

function row_of({ path, verb, word }: Live['now']): string {
  if (path) return path
  return verb === 'Testing' ? 'All tests' : word === 'the latest change' ? 'Its own change' : 'All files'
}

function trail_of(live: Live | undefined, facts: Facts): { visits: Visit[]; lanes: Lane[] } {
  const visits: Visit[] = []
  for (const { hop, move } of [...(live?.past ?? [])].reverse()) {
    const row = row_of(hop)
    const failed = hop.verb === 'Testing' && move.is_done && move.code !== null && move.code !== 0
    const last = visits.at(-1)
    if (last && last.row === row && last.verb === hop.verb) visits[visits.length - 1] = { ...last, says: said_of(hop), count: last.count + 1, failed }
    else visits.push({ key: `${move.nr} ${hop.verb} ${row}`, row, verb: hop.verb, says: said_of(hop), count: 1, failed })
  }
  const shown = visits.slice(-visits_most)
  const latest = [...new Set([...shown].reverse().map(({ row }) => row))].slice(0, lanes_most)
  const kept = shown.filter(({ row }) => latest.includes(row))
  const rows = [...new Set(kept.map(({ row }) => row))].map((id) => ({ id, name: base(id), place: place_of(id, facts.by_path) }))
  const places = [...new Set(rows.flatMap(({ place }) => place || []))]
  const lanes = rows.map((each) => ({ ...each, nr: places.indexOf(each.place) + 1 }))
  return { visits: kept, lanes }
}

const tone_of = ({ result, ms }: Step) => (ms === null || result === 'pending' ? 'now' : refused.has(result) ? 'bad' : cut_short.has(result) ? 'cut' : 'good')
const word_of = { now: 'at work', bad: 'turned down', cut: 'cut short', good: 'done' }

function Life({ run, now }: { run: Run; now: number }) {
  const all = tries(run).filter(({ action, started_ms }) => step_names[action] && started_ms <= now)
  const shown = all.slice(-steps_most)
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

function Trail({ visits, lanes, at, turn, plays, play, does, wears, seed }: { visits: Visit[]; lanes: Lane[]; at: number; turn: (at: number) => void; plays: boolean; play: () => void; does: string; wears: string; seed: number }) {
  const tall = lanes.length * lane_high
  const y_of = (row: string) => lanes.findIndex(({ id }) => id === row) * lane_high + lane_top
  return (
    <div class="trail">
      <div class="lanes" style={{ height: lanes_most * lane_high }}>
        {lanes.map(({ id, name, place, nr }, k) => (
          <a key={id} class="lane-name" style={{ top: k * lane_high, height: lane_high, width: names_wide }} {...(place ? { href: to_inside('file', place) } : {})} title={id}>
            <b data-off={place ? undefined : ''}>{nr || ''}</b><Words kind="small" firm cut>{name}</Words>
          </a>
        ))}
        <div class="walk" style={{ left: names_wide }}>
          <Wide>{(wide) => {
            const gap = Math.max(mark_least, Math.min(mark_most, (wide - 56) / Math.max(1, visits.length - 1)))
            const x_of = (k: number) => 8 + k * gap
            const last = visits[at]
            const d = visits.map(({ row }, k) => (k ? `H${x_of(k)}V${y_of(row)}` : `M${x_of(0)} ${y_of(row)}`)).join('')
            return (
              <>
                <svg width={wide} height={tall} aria-hidden="true">
                  {lanes.map(({ id }) => <path key={id} class="lane-line" d={`M0 ${y_of(id)}H${wide}`} />)}
                  <path class="path" d={d} pathLength={1} />
                </svg>
                {visits.map(({ key, row, verb, says, count, failed }, k) => <button key={key} class="visit" onClick={() => turn(k)} aria-label={says} data-later={k > at ? '' : undefined} data-verb={verb} data-failed={failed ? '' : undefined} title={`${says}${count > 1 ? `, ${count} times` : ''}`} style={{ left: x_of(k), top: y_of(row), animationDelay: `${k * 30}ms` }} />)}
                {last && <span class="walker" style={{ transform: `translate(${x_of(at) + 12}px, ${y_of(last.row) - 16}px)` }}><Agent size={28} does={does} wears={wears} seed={seed} /></span>}
              </>
            )
          }}</Wide>
        </div>
      </div>
      <div class="verbs"><Press icon={plays ? 'pause' : 'play'} says={plays ? 'Pause' : 'Replay what it did'} press={play} /><Press icon="now" says="Back to now" off={at >= visits.length - 1} press={() => turn(visits.length)} />{verbs.map(({ verb, name }) => <span key={verb}><i class="visit" data-verb={verb} /><Words kind="small" tone="quiet">{name}</Words></span>)}</div>
    </div>
  )
}

function Numbered({ lanes, children }: { lanes: Lane[]; children: ComponentChildren }) {
  const own = useRef<HTMLDivElement>(null)
  const [tags, put] = useState<Tag[]>([])
  const read = () => {
    const home = own.current!.getBoundingClientRect()
    const seen = new Set<string>()
    const next = lanes.flatMap(({ place, nr }): Tag[] => {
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
  useEffect(() => own.current!.scrollIntoView({ block: 'nearest', behavior: 'smooth' }), [])
  const { visits, lanes } = trail_of(is_past ? undefined : live, facts)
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
  const seen = visit ? look_of(visit.verb, step) : does
  const lit = [...new Set([...lanes.map(({ place }) => place), ...(lanes.length ? [] : [run.file])].filter((path) => facts.by_path.has(path)))]
  return (
    <>
      <section class="journey" data-twig="" ref={own}>
        <div class="who">
          <Agent size={44} does={seen} wears={step} seed={run.id} />
          <div><Words kind="title" cut>{base(run.file)}</Words><Words kind="small" tone="work" cut>{visit ? visit.says : live && !is_past ? said_of(live.now) : step}</Words></div>
          {bugs.length > 0 && <span class="frame" title={many(bugs.length, 'bug')} style={{ gridTemplateColumns: `repeat(${Math.min(bugs.length, bugs_most)}, 14px)` }}>{bugs.slice(0, bugs_most).map((row) => <Passenger key={row.id} size={14} harm={severity_of(row.harm)} seed={row.id} />)}</span>}
          <a class="link" href={to_inside('run', run.id)}><Words kind="small" firm>Code</Words></a>
          <Press icon="close" says="Show every agent" press={close} />
        </div>
        <Life run={run} now={now} />
      </section>
      <div class="places" data-alone={is_past ? '' : undefined}>
        {!is_past && <Trail visits={visits} lanes={lanes} at={spot} turn={turn} plays={plays} play={start} does={seen} wears={step} seed={run.id} />}
        <Numbered lanes={lanes}>{chart([run.id], lit, there, seen)}</Numbered>
      </div>
    </>
  )
}
