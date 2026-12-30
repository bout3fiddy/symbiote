import { useEffect, useMemo, useRef, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { ago, base, file_of, many, since, span, stage_means, stages, step_names, time } from '../facts'
import { severity_of } from '../health'
import { title_of } from '../invariants'
import { to_inside } from '../links'
import { Agent, Lines, Row, State, Words } from '../parts'
import type { Box, Stop } from '../queue'
import { box_most, boxes_of, landed_in, log_of, pile, stops_at } from '../queue'
import type { Seats as Seated } from '../crowd'
import { Crowd, depth_of, large, plain, seat, use_spots } from '../crowd'
import type { Run } from '../store'
import { minute_ms } from '../store'
import { use_rules } from './invariants'

const hour_ms = 60 * minute_ms
const moments = 96
const moment_ms = 15 * minute_ms
const play_ms = 48_000
const beats = 4
const queue_top = 14
const crew_wide = 6
const crew_narrow = 3
const rows_most = 6
const [boxes_wide, boxes_narrow] = [7, 4]
const pitch = 34
const large_from = 140

function Seats({ taken, places }: { taken: number; places: number }) {
  return <span class="seats" role="img" aria-label={`${taken} of ${places} places in use`}>{Array.from({ length: places }, (_, k) => <i key={k} data-on={k < taken ? '' : undefined} />)}</span>
}

function Inside({ stop, now, is_past }: { stop: Stop; now: number; is_past: boolean }) {
  const { action, waiting, working } = stop
  const own = useRef<HTMLDivElement>(null)
  const is_pile = action === pile
  useEffect(() => own.current!.scrollIntoView({ block: 'nearest', behavior: 'smooth' }), [action])
  return (
    <div class="aboard" ref={own}>
      {!is_pile && <section>
        <Words firm>{working.length ? `At work in ${step_names[action]}` : `Nobody is at work in ${step_names[action]}`}</Words>
        <div class="list">{working.slice(0, rows_most).map((run, k, all) => <Row key={run.id} href={to_inside('run', run.id)} lead={<Agent size={28} does={step_names[action]!} seed={run.id} />} title={file_of(run)} note={run.title ?? ''} end={is_past ? <span /> : <Words kind="small" tone="quiet">{span(now - since(run))}</Words>} last={k === all.length - 1} />)}</div>
        {working.length > rows_most && <Words kind="small" tone="quiet">{`and ${working.length - rows_most} more`}</Words>}
      </section>}
      <section>
        <Words firm>{is_pile ? 'Waiting in the pile, the longest wait first' : waiting.length ? `Waiting for ${step_names[action]}, the longest wait first` : `Nothing waits for ${step_names[action]}`}</Words>
        <div class="list">{waiting.slice(0, rows_most).map(({ row, title, file, from_ms }, k, all) => <Row key={row.id} href={row.run ? to_inside('run', row.run) : file ? to_inside('file', file) : ''} title={title || base(file) || 'A bug that is settled now'} note={`${title && file ? `${base(file)}, ` : ''}waiting ${span(now - from_ms)}, found ${ago(row.found_ms, now)}`} end={row.harm ? <State kind={severity_of(row.harm)} /> : <span />} last={k === all.length - 1} />)}</div>
        {waiting.length > rows_most && <Words kind="small" tone="quiet">{`and ${waiting.length - rows_most} more`}</Words>}
      </section>
    </div>
  )
}

const drawn = { play: 'M3 1L14 8L3 15Z', pause: 'M2 1h4v14H2zM10 1h4v14h-4z', now: 'M2 1L11 8L2 15ZM12 1h3v14h-3z' }

function Press({ icon, says, off = false, press }: { icon: keyof typeof drawn; says: string; off?: boolean; press: () => void }) {
  return <button class="press" onClick={press} disabled={off} aria-label={says} title={says}><svg width="18" height="18" viewBox="0 0 16 16" aria-hidden="true"><path d={drawn[icon]} fill="currentColor" /></svg></button>
}

type Moment = { from: number; stops: Stop[] }

function Past({ day, at, turn, plays, play }: { day: Moment[]; at: number; turn: (at: number) => void; plays: boolean; play: (on: boolean) => void }) {
  const series = useMemo(() => {
    const sum = (count: (stop: Stop) => number) => day.map(({ stops }) => stops.reduce((all, stop) => all + count(stop), 0))
    return [{ name: 'Waiting', tone: 'bug', values: sum(({ waiting }) => waiting.length) }, { name: 'At work', tone: 'work', values: sum(({ working }) => working.length) }]
  }, [day])
  const labels = useMemo(() => day.map(({ from }, k) => (k === moments ? 'Now' : time(from))), [day])
  const start = () => {
    if (!plays && at >= moments) turn(0)
    play(!plays)
  }
  const move = (to: number) => {
    play(false)
    turn(to)
  }
  return (
    <div class="player">
      <Press icon={plays ? 'pause' : 'play'} says={plays ? 'Pause' : at < moments ? 'Play on' : 'Play the last 24 hours'} press={start} />
      <Press icon="now" says="Back to now" off={at >= moments} press={() => move(moments)} />
      <div class="scrub">
        <Lines height={44} at={at < moments ? at : -1} labels={labels} unit="" series={series} />
        <input type="range" min={0} max={moments} step="any" value={at} aria-label="Time shown in the pipeline" aria-valuetext={at < moments ? labels[Math.round(at)] : 'Now'} onInput={(e) => move(Number(e.currentTarget.value))} />
      </div>
    </div>
  )
}

function use_play(plays: boolean, at: number, turn: (at: number) => void, play: (on: boolean) => void): void {
  const from = useRef(at)
  from.current = at
  useEffect(() => {
    if (!plays) return
    let last = performance.now()
    let asked = requestAnimationFrame(function next(ms) {
      const to = Math.min(moments, from.current + (Math.max(0, Math.min(100, ms - last)) / play_ms) * moments)
      last = ms
      turn(to)
      if (to >= moments) play(false)
      else asked = requestAnimationFrame(next)
    })
    return () => cancelAnimationFrame(asked)
  }, [plays])
}

function Change({ by, more_is_good = false }: { by: number; more_is_good?: boolean }) {
  if (!by) return null
  return <span class="change" data-good={by > 0 === more_is_good ? '' : undefined}><svg width="10" height="10" viewBox="0 0 10 10"><path d={by > 0 ? 'M5 1L10 9H0Z' : 'M5 9L0 1H10Z'} fill="currentColor" /></svg><Words kind="small" firm tone={by > 0 === more_is_good ? 'good' : 'bug'}>{String(Math.abs(by))}</Words></span>
}

function Landed({ count }: { count: number }) {
  return <span class="landed"><svg width="12" height="12" viewBox="0 0 12 12"><path d="M1 6.5L4.5 10L11 2.5" fill="none" stroke="currentColor" stroke-width="2.5" /></svg><Words kind="small" firm tone="good">{String(count)}</Words></span>
}

const turned = (by: number) => (by ? `${Math.abs(by)} ${by > 0 ? 'more' : 'fewer'}` : 'the same')

function Platform({ name, working, cells, stuck, now }: { name: string; working: Run[]; cells: number; stuck: boolean; now: number }) {
  const seats = useRef<Seated>([])
  const shown = useRef<Run[]>([])
  const by_id = new Map(working.map((run) => [run.id, run]))
  seats.current = seat(seats.current, working.map(({ id }) => id))
  const more = working.length - cells
  return (
    <div class="platform">
      {Array.from({ length: cells }, (_, k) => {
        const run = by_id.get(seats.current[k] ?? -1)
        if (run) shown.current[k] = run
        const last = shown.current[k]
        return last ? <a key={k} data-off={run ? undefined : ''} tabIndex={run ? 0 : -1} aria-hidden={!run} href={to_inside('run', last.id)} title={`${file_of(last)}${last.with?.length ? `, ${last.with.length + 1} bugs together` : ''}${now ? `, ${span(now - since(last))}` : ''}`} aria-label={`${name}: ${file_of(last)}`}><Agent size={28} does={name} wears={name} seed={k * 7 + 1} />{!!last.with?.length && <span class="carries">{[last.id, ...last.with].map((id) => <i key={id} />)}</span>}</a> : <span key={k} />
      })}
      <span class="more-of"><Words kind="small" firm tone="work">{more > 0 ? `+${more}` : ''}</Words></span>
      {stuck && <span class="nobody" role="img" aria-label="Nobody on it" title="Nobody on it" />}
    </div>
  )
}

function Pile({ boxes, names, now, slots, count, by, plays, open, press, high }: { boxes: Box[]; names: Map<number, string>; now: number; slots: Seated; count: number; by: number; plays: boolean; open: boolean; press: () => void; high: number }) {
  const by_id = new Map(boxes.map((box) => [box.id, box]))
  const more = boxes.length - slots.filter((id) => id !== null).length
  const says = `Pile: ${many(count, 'proven bug')} waiting for up to two others in the same file or with the same rule. ${turned(by)} than an hour ago`
  return (
    <section class="pile">
      <button class="sign" onClick={press} aria-expanded={open} aria-label={says} title={says}>
        <span class="pile-name"><Words firm>Pile</Words></span>
        <span class="count"><Words kind="figure">{String(count)}</Words><span class="turns-by" data-off={plays ? '' : undefined}><Change by={by} /></span></span>
      </button>
      <div class="boxes">
        <div class="queue" style={{ height: pitch - 5 }} />
        {Array.from({ length: high }, (_, k) => {
          const box = by_id.get(slots[k] ?? -1)
          const rule = box?.rule
          const left = box?.leaves_ms ? box.leaves_ms - now : 0
          const name = !box ? '' : rule ? names.get(rule) ?? 'Same rule' : base(box.file)
          const href = !box ? '' : rule ? to_inside('rule', rule) : box.file ? to_inside('file', box.file) : ''
          return <a key={k} class="box" data-full={box?.waits.length === box_most ? '' : undefined} data-empty={box ? undefined : ''} {...(href ? { href } : {})} title={box ? `${many(box.waits.length, 'bug')}, ${rule ? `one rule: ${name}` : name}${left > 0 ? `, leaves within ${span(left)}` : ''}` : ''}><span class="slots"><i /><i /><i /></span><Words kind="small" cut>{name}</Words>{left > 0 && <span class="left"><Words kind="small" tone="quiet">{span(left)}</Words></span>}</a>
        })}
      </div>
      <span class="more-of"><Words kind="small" firm tone="quiet">{more > 0 ? `+${more}` : ''}</Words></span>
    </section>
  )
}

function use_slots(boxes: Box[], high: number): Seated {
  const slots = useRef<Seated>([])
  slots.current = seat(slots.current, boxes.map(({ id }) => id))
  return Array.from({ length: high }, (_, k) => slots.current[k] ?? null)
}

export function Pipeline({ facts, now, narrow }: { facts: Facts; now: number; narrow: boolean }) {
  const [open, turn] = useState('')
  const [moment, move] = useState(moments)
  const [plays, play] = useState(false)
  const line = useRef<HTMLDivElement>(null)
  const spots = use_spots(line)
  const is_past = moment < moments
  const held = useRef(now)
  if (!is_past) held.current = now
  const log = useMemo(() => log_of(facts, now), [facts])
  const day = useMemo(() => Array.from({ length: moments + 1 }, (_, k) => {
    const from = held.current - (moments - k) * moment_ms
    return { from, stops: stops_at(log, from) }
  }), [log])
  use_play(plays, moment, move, play)
  useEffect(() => { if (plays && narrow) turn('') }, [plays])
  const beat = is_past ? Math.floor(moment * beats) / beats : moments
  const at = held.current - (moments - beat) * moment_ms
  const stops = useMemo(() => stops_at(log, at), [log, at])
  const before = useMemo(() => stops_at(log, at - hour_ms), [log, at])
  const most = useMemo(() => stops.map(({ action }, k) => (action === pile ? 0 : Math.max(...day.map((each) => each.stops[k]!.waiting.length)))), [day])
  const grow = !narrow && (spots[0] ? spots[0].right - spots[0].left : 0) >= large_from ? large : plain
  const deep = most.map((count, k) => queue_top + depth_of(count, spots[k] ? spots[k]!.right - spots[k]!.left : 160, grow, !narrow) + 6)
  const deepest = Math.max(...deep)
  const piled = stops.findIndex(({ action }) => action === pile)
  const found = use_rules(facts)
  const names = useMemo(() => new Map(found?.rules.map((rule) => [rule.id, title_of(rule)])), [found])
  const boxes = useMemo(() => boxes_of(stops[piled]!.waiting, is_past ? null : facts.yard.piles), [stops, is_past])
  const high = narrow ? boxes_narrow : boxes_wide
  const slots = use_slots(boxes, high)
  const seats = slots.flatMap((id) => {
    const own = boxes.find((box) => box.id === id)?.waits ?? []
    return Array.from({ length: box_most }, (_, k) => own[k]?.row.id ?? null)
  })
  const landed = useMemo(() => ({ now: landed_in(log, at - hour_ms, at), before: landed_in(log, at - 2 * hour_ms, at - hour_ms) }), [log, at])
  const taken = is_past ? stops.reduce((sum, { working }) => sum + working.length, 0) : facts.yard.active.length
  const places = facts.yard.places ?? 0
  const chosen = stops.find(({ action }) => action === open)
  const crowd = useMemo(() => <Crowd stops={stops} spots={spots} at={at} centred={!narrow} held={{ stop: piled, seats, pitch }} grow={grow} />, [stops, spots, narrow, seats.join(), grow])
  const by_hour = (k: number) => stops[k]!.waiting.length - before[k]!.waiting.length
  const metro = useMemo(() => stages.map(({ name: stage, steps }) => {
    const busy = stops.filter(({ action }) => steps.includes(action)).reduce((sum, { working }) => sum + working.length, 0)
    return [
      stage === 'Fix' && <Pile key={pile} boxes={boxes} names={names} now={at} slots={slots} count={stops[piled]!.waiting.length} by={by_hour(piled)} plays={plays} open={open === pile} press={() => turn(open === pile ? '' : pile)} high={high} />,
      <section key={stage} class="stage" data-stage={stage}>
        <div class="stage-name"><Words firm tone="light">{stage}</Words><span title={`${many(busy, 'agent at work', 'agents at work')}${stage === 'Find' && facts.yard.piles ? `, ${many(facts.yard.piles.kept_for_finding, 'place')} kept for it` : ''}`}><Agent size={16} mood={busy ? 'awake' : 'asleep'} /><Words firm tone="light">{String(busy)}</Words></span></div>
        <ol class="metro" style={{ '--steps': steps.length }}>
          {steps.map((step) => {
        const k = stops.findIndex(({ action }) => action === step)
        const { action, waiting, working } = stops[k]!
        const name = step_names[action]!
        const is_last = action === 'publish'
        const by = is_last ? landed.now - landed.before : waiting.length - before[k]!.waiting.length
        const says = `${name}, ${stage_means[action]!.toLowerCase()}: ${waiting.length} waiting, ${working.length} at work. ${is_last ? `${landed.now} merged in the last hour, ${turned(by)} than the hour before` : `${turned(by)} waiting than an hour ago`}`
        const press = () => turn(open === action ? '' : action)
        return (
          <li key={action} data-on={working.length ? '' : undefined}>
            <button class="sign" onClick={press} tabIndex={-1} title={says}>
              <Words firm>{name}</Words>
              <span class="count"><Words kind="figure">{String(waiting.length)}</Words><span class="turns-by" data-off={plays ? '' : undefined}>{is_last && <Landed count={landed.now} />}<Change by={by} more_is_good={is_last} /></span></span>
            </button>
            <div class="queue" style={{ height: narrow ? deep[k] : deepest }} />
            <button class="stop" onClick={press} aria-expanded={open === action} aria-label={says}><i /></button>
            <Platform name={name} working={working} cells={narrow ? crew_narrow : crew_wide} stuck={!plays && waiting.length > 0 && !working.length} now={is_past ? 0 : now} />
          </li>
        )
      })}
        </ol>
      </section>,
    ]
  }), [stops, before, landed, open, plays, narrow, deep.join(), slots.join(), boxes, names])
  return (
    <div class="full pipeline">
      <div class="title">
        <Words kind="title">Pipeline</Words>
        <div class="load" role="img" aria-label={places ? `${taken} of ${places} places in use` : many(taken, 'agent at work', 'agents at work')} title={places ? 'Places in use' : 'Agents at work'}>
          {places > 0 ? <Seats taken={Math.min(taken, places)} places={places} /> : <Agent size={20} />}
          <Words firm tone="work">{places ? `${taken}/${places}` : String(taken)}</Words>
        </div>
      </div>
      <Past day={day} at={moment} turn={move} plays={plays} play={play} />
      <div class="tracks" ref={line}>{metro}{crowd}</div>
      {chosen && <Inside stop={chosen} now={at} is_past={is_past} />}
    </div>
  )
}
