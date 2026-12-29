import { useEffect, useMemo, useRef, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { ago, base, file_of, many, since, span, stage_means, step_names, time, tries } from '../facts'
import { severity_of } from '../health'
import { to_inside } from '../links'
import { Agent, Lines, Row, State, Words } from '../parts'
import type { Stop } from '../queue'
import { log_of, stops_at } from '../queue'
import type { Seats as Seated } from '../crowd'
import { Crowd, rows_of, seat, step_y, use_spots } from '../crowd'
import type { Run } from '../store'
import { minute_ms } from '../store'

const hour_ms = 60 * minute_ms
const moments = 96
const moment_ms = 15 * minute_ms
const play_ms = 48_000
const beats = 4
const queue_top = 14
const crew_wide = 6
const crew_narrow = 3
const rows_most = 6

function usual_of(facts: Facts, now: number): number {
  const from = now - hour_ms
  const live = new Set(facts.yard.active)
  const busy = facts.every.reduce((sum, run) => sum + tries(run).reduce((own, step) => {
    if (step.ms === null && !live.has(run.id)) return own
    const end = step.ms === null ? now : step.started_ms + step.ms
    return own + Math.max(0, Math.min(end, now) - Math.max(step.started_ms, from))
  }, 0), 0)
  return Math.round(busy / hour_ms)
}

function Seats({ taken, places }: { taken: number; places: number }) {
  return <span class="seats" role="img" aria-label={`${taken} of ${places} places in use`}>{Array.from({ length: places }, (_, k) => <i key={k} data-on={k < taken ? '' : undefined} />)}</span>
}

function Inside({ stop, now, is_past }: { stop: Stop; now: number; is_past: boolean }) {
  const { action, waiting, working } = stop
  const own = useRef<HTMLDivElement>(null)
  useEffect(() => own.current!.scrollIntoView({ block: 'nearest', behavior: 'smooth' }), [action])
  return (
    <div class="aboard" ref={own}>
      <section>
        <Words firm>{working.length ? `At work in ${step_names[action]}` : `Nobody is at work in ${step_names[action]}`}</Words>
        <div class="list">{working.slice(0, rows_most).map((run, k, all) => <Row key={run.id} href={to_inside('run', run.id)} lead={<Agent size={28} does={step_names[action]!} seed={run.id} />} title={file_of(run)} note={run.title ?? ''} end={is_past ? <span /> : <Words kind="small" tone="quiet">{span(now - since(run))}</Words>} last={k === all.length - 1} />)}</div>
        {working.length > rows_most && <Words kind="small" tone="quiet">{`and ${working.length - rows_most} more`}</Words>}
      </section>
      <section>
        <Words firm>{waiting.length ? `Waiting for ${step_names[action]}, the longest wait first` : `Nothing waits for ${step_names[action]}`}</Words>
        <div class="list">{waiting.slice(0, rows_most).map(({ row, title, file, from_ms }, k, all) => <Row key={row.id} href={row.run ? to_inside('run', row.run) : file ? to_inside('file', file) : ''} title={title || base(file) || 'A bug that is settled now'} note={`${title && file ? `${base(file)}, ` : ''}waiting for ${span(now - from_ms)}, found ${ago(row.found_ms, now)}`} end={row.harm ? <State kind={severity_of(row.harm)} /> : <span />} last={k === all.length - 1} />)}</div>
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
    <div class="past">
      <Press icon={plays ? 'pause' : 'play'} says={plays ? 'Pause' : at < moments ? 'Play on' : 'Play the last 24 hours'} press={start} />
      <Press icon="now" says="Back to now" off={at >= moments} press={() => move(moments)} />
      <div class="scrub">
        <Lines height={56} at={at < moments ? at : -1} labels={labels} unit="The last 24 hours" series={series} />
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

function Change({ by }: { by: number }) {
  if (!by) return <Words kind="small" tone="quiet">Same as an hour ago</Words>
  return <Words kind="small" tone={by > 0 ? 'bug' : 'good'}>{`${Math.abs(by)} ${by > 0 ? 'more' : 'fewer'} in an hour`}</Words>
}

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
        return last ? <a key={k} data-off={run ? undefined : ''} tabIndex={run ? 0 : -1} aria-hidden={!run} href={to_inside('run', last.id)} title={now ? `${file_of(last)}, ${span(now - since(last))}` : file_of(last)} aria-label={`${name}: ${file_of(last)}`}><Agent size={28} does={name} wears={name} seed={k * 7 + 1} /></a> : <span key={k} />
      })}
      <span class="more-of"><Words kind="small" firm tone="work">{more > 0 ? `+${more}` : ''}</Words></span>
      {stuck && <span class="nobody"><Words kind="small" firm tone="bug">Nobody on it</Words></span>}
    </div>
  )
}

export function Pipeline({ facts, now, narrow }: { facts: Facts; now: number; narrow: boolean }) {
  const [open, turn] = useState('')
  const [moment, move] = useState(moments)
  const [plays, play] = useState(false)
  const line = useRef<HTMLOListElement>(null)
  const spots = use_spots(line)
  const is_past = moment < moments
  const held = useRef(now)
  if (!is_past) held.current = now
  const log = useMemo(() => log_of(facts, now), [facts])
  const usual = useMemo(() => usual_of(facts, now), [facts])
  const day = useMemo(() => Array.from({ length: moments + 1 }, (_, k) => {
    const from = held.current - (moments - k) * moment_ms
    return { from, stops: stops_at(log, from) }
  }), [log])
  use_play(plays, moment, move, play)
  const beat = is_past ? Math.floor(moment * beats) / beats : moments
  const at = held.current - (moments - beat) * moment_ms
  const stops = useMemo(() => stops_at(log, at), [log, at])
  const before = useMemo(() => stops_at(log, at - hour_ms), [log, at])
  const most = useMemo(() => stops.map((_, k) => Math.max(...day.map((each) => each.stops[k]!.waiting.length))), [day])
  const deep = most.map((count, k) => queue_top + step_y * Math.max(1, rows_of(count, spots[k] ? spots[k]!.right - spots[k]!.left : 160)) + 6)
  const deepest = Math.max(...deep)
  const taken = is_past ? stops.reduce((sum, { working }) => sum + working.length, 0) : facts.yard.active.length
  const places = facts.yard.places ?? 0
  const chosen = stops.find(({ action }) => action === open)
  const crowd = useMemo(() => <Crowd stops={stops} spots={spots} at={at} centred={!narrow} />, [stops, spots, narrow])
  const metro = useMemo(() => (
    <ol class="metro" ref={line}>
      {stops.map(({ action, waiting, working }, k) => {
        const name = step_names[action]!
        const press = () => turn(open === action ? '' : action)
        return (
          <li key={action} data-on={working.length ? '' : undefined}>
            <button class="sign" onClick={press} tabIndex={-1}>
              <Words firm>{name}</Words>
              {!narrow && <Words kind="small" tone="quiet">{stage_means[action]!}</Words>}
              <Words kind="small" firm>{`${waiting.length} waiting`}</Words>
              <span class="change" data-off={plays ? '' : undefined}><Change by={waiting.length - before[k]!.waiting.length} /></span>
            </button>
            <div class="queue" style={{ height: narrow ? deep[k] : deepest }} />
            <button class="stop" onClick={press} aria-expanded={open === action} aria-label={`${name}: ${waiting.length} waiting, ${working.length} at work`}><i /></button>
            <Platform name={name} working={working} cells={narrow ? crew_narrow : crew_wide} stuck={!plays && waiting.length > 0 && !working.length} now={is_past ? 0 : now} />
          </li>
        )
      })}
    </ol>
  ), [stops, before, open, plays, narrow, deep.join()])
  return (
    <div class="full pipeline">
      <div class="title">
        <div><Words kind="title">{is_past ? `The pipeline at ${time(at)}` : 'The pipeline'}</Words><Words kind="small" tone="quiet">The crowd at each station is bugs waiting for that stage, darker when more serious. Those that waited over six hours nod off. The blue agents pick them up. Press a station to see both.</Words></div>
        <div class="load">
          {places > 0 && <Seats taken={Math.min(taken, places)} places={places} />}
          <Words kind="small" firm tone="work">{places ? `${taken} of ${places} places in use` : many(taken, 'agent at work', 'agents at work')}</Words>
          <span class="change" data-off={is_past ? '' : undefined}><Words kind="small" tone="quiet">{`${usual} on average over the last hour`}</Words></span>
        </div>
      </div>
      <div class="tracks">{metro}{crowd}</div>
      <Past day={day} at={moment} turn={move} plays={plays} play={play} />
      {chosen && <Inside stop={chosen} now={at} is_past={is_past} />}
    </div>
  )
}
