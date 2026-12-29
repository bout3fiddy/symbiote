import { useEffect, useMemo, useRef, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { ago, base, file_of, many, since, span, stage_means, step_names, time, tries } from '../facts'
import { severity_of } from '../health'
import { to_inside } from '../links'
import { Agent, Lines, Passenger, Row, State, Words } from '../parts'
import type { Log, Stop } from '../queue'
import { log_of, stops_at } from '../queue'
import { use_crossings } from '../crossing'
import { minute_ms } from '../store'

const hour_ms = 60 * minute_ms
const queue_most = 60
const [busy_from, packed_from] = [12, 30]
const tired_ms = 6 * hour_ms
const moments = 96
const moment_ms = 15 * minute_ms
const play_ms = 240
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

function Past({ log, now, at, turn }: { log: Log; now: number; at: number; turn: (at: number) => void }) {
  const [plays, play] = useState(false)
  const day = useMemo(() => Array.from({ length: moments + 1 }, (_, k) => {
    const from = now - (moments - k) * moment_ms
    const stops = stops_at(log, from)
    return { from, waiting: stops.reduce((sum, { waiting }) => sum + waiting.length, 0), working: stops.reduce((sum, { working }) => sum + working.length, 0) }
  }), [log])
  useEffect(() => {
    if (!plays) return
    if (at >= moments) return play(false)
    const timer = setTimeout(() => turn(at + 1), play_ms)
    return () => clearTimeout(timer)
  }, [plays, at])
  const start = () => {
    if (!plays && at >= moments) turn(0)
    play(!plays)
  }
  return (
    <div class="past">
      <div class="replay">
        <button class="more" onClick={start}><Words kind="small" firm>{plays ? 'Stop' : at < moments ? 'Play on' : 'Play the last 24 hours'}</Words></button>
        {at < moments && <button class="more" onClick={() => { play(false); turn(moments) }}><Words kind="small" firm tone="work">Back to now</Words></button>}
      </div>
      <div class="scrub">
        <Lines height={56} at={at < moments ? at : -1} labels={day.map(({ from }, k) => (k === moments ? 'Now' : time(from)))} unit="Drag to see the pipeline at that time" series={[{ name: 'Waiting', tone: 'bug', values: day.map(({ waiting }) => waiting) }, { name: 'At work', tone: 'work', values: day.map(({ working }) => working) }]} />
        <input type="range" min={0} max={moments} value={at} aria-label="Time shown in the pipeline" aria-valuetext={at < moments ? time(day[at]!.from) : 'Now'} onInput={(e) => { play(false); turn(Number(e.currentTarget.value)) }} />
      </div>
    </div>
  )
}

function Change({ by }: { by: number }) {
  if (!by) return <Words kind="small" tone="quiet">Same as an hour before</Words>
  return <Words kind="small" tone={by > 0 ? 'bug' : 'good'}>{`${Math.abs(by)} ${by > 0 ? 'more' : 'fewer'} than an hour before`}</Words>
}

export function Pipeline({ facts, now, narrow }: { facts: Facts; now: number; narrow: boolean }) {
  const [open, turn] = useState('')
  const [moment, move] = useState(moments)
  const [line, over] = [useRef<HTMLOListElement>(null), useRef<HTMLDivElement>(null)]
  const log = useMemo(() => log_of(facts, now), [facts])
  const usual = useMemo(() => usual_of(facts, now), [facts])
  const is_past = moment < moments
  const at = now - (moments - moment) * moment_ms
  const stops = stops_at(log, at)
  const before = stops_at(log, at - hour_ms)
  const taken = is_past ? stops.reduce((sum, { working }) => sum + working.length, 0) : facts.yard.active.length
  const places = facts.yard.places ?? 0
  const crew = narrow ? crew_narrow : crew_wide
  const chosen = stops.find(({ action }) => action === open)
  use_crossings(line, over)
  return (
    <div class="full">
      <div class="title">
        <div><Words kind="title">{is_past ? `The pipeline at ${time(at)}` : 'The pipeline'}</Words><Words kind="small" tone="quiet">The crowd at each station is bugs waiting for that stage, darker when more serious. Those that waited over six hours nod off. The blue agents pick them up. Press a station to see both.</Words></div>
        <div class="load">
          {places > 0 && <Seats taken={Math.min(taken, places)} places={places} />}
          <Words kind="small" firm tone="work">{places ? `${taken} of ${places} places in use` : many(taken, 'agent at work', 'agents at work')}</Words>
          {!is_past && <Words kind="small" tone="quiet">{`${usual} on average over the last hour`}</Words>}
        </div>
      </div>
      <div class="tracks">
        <ol class="metro" ref={line}>
          {stops.map(({ action, waiting, working }, k) => {
            const name = step_names[action]!
            const is_stuck = waiting.length > 0 && !working.length
            const press = () => turn(open === action ? '' : action)
            return (
              <li key={action} data-on={working.length ? '' : undefined}>
                <button class="sign" onClick={press} tabIndex={-1}>
                  <Words firm>{name}</Words>
                  {!narrow && <Words kind="small" tone="quiet">{stage_means[action]!}</Words>}
                  <Words kind="small" firm tone={is_stuck ? 'bug' : 'ink'}>{waiting.length ? `${waiting.length} waiting${is_stuck ? ', nobody on it' : ''}` : 'Nothing waiting'}</Words>
                  <Change by={waiting.length - before[k]!.waiting.length} />
                </button>
                <div class="queue" aria-hidden="true" data-full={waiting.length >= packed_from ? 'packed' : waiting.length >= busy_from ? 'busy' : undefined}>
                  {waiting.slice(0, queue_most).map(({ row, from_ms }, nr) => <i key={row.id} data-rider={row.id} style={{ zIndex: queue_most - nr }}><Passenger harm={severity_of(row.harm)} tired={at - from_ms > tired_ms} seed={row.id} /></i>)}
                </div>
                <button class="stop" onClick={press} aria-expanded={open === action} aria-label={`${name}: ${waiting.length} waiting, ${working.length} at work`}><i /></button>
                <div class="platform">
                  {working.slice(0, crew).map((run) => <a key={run.id} href={to_inside('run', run.id)} title={is_past ? file_of(run) : `${file_of(run)}, ${span(now - since(run))}`} aria-label={`${name}: ${file_of(run)}`}><Agent size={28} does={name} wears={name} seed={run.id} /></a>)}
                  {working.length > crew && <Words kind="small" firm tone="work">{`+${working.length - crew}`}</Words>}
                </div>
              </li>
            )
          })}
        </ol>
        <div class="leaving" ref={over} aria-hidden="true" />
      </div>
      <Past log={log} now={now} at={moment} turn={move} />
      {chosen && <Inside stop={chosen} now={at} is_past={is_past} />}
    </div>
  )
}
