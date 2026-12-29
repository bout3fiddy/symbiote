import { useEffect, useMemo, useRef, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { action_of, ago, base, file_of, many, order, since, span, stage_means, step_names, tries } from '../facts'
import { severity_of } from '../health'
import { to_inside } from '../links'
import { Agent, Row, State, Words } from '../parts'
import type { BugRow, Run } from '../store'
import { minute_ms } from '../store'

type Stop = { action: string; waiting: BugRow[]; working: Run[] }

const hour_ms = 60 * minute_ms
const queue_most = 48
const crew_wide = 6
const crew_narrow = 3
const rows_most = 6

function stops_of(facts: Facts, now: number): Stop[] {
  const taken = new Set(facts.yard.active)
  const waiting = facts.yard.rows.filter((row) => !row.is_over && !taken.has(row.run ?? 0) && (row.rests_until_ms ?? 0) <= now)
  return order.map((action) => ({
    action,
    waiting: waiting.filter(({ step }) => step === action).sort((a, b) => a.found_ms - b.found_ms),
    working: facts.going.filter((run) => action_of(run) === action).sort((a, b) => since(a) - since(b)),
  }))
}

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

function Inside({ stop, now }: { stop: Stop; now: number }) {
  const { action, waiting, working } = stop
  const own = useRef<HTMLDivElement>(null)
  useEffect(() => own.current!.scrollIntoView({ block: 'nearest', behavior: 'smooth' }), [action])
  return (
    <div class="aboard" ref={own}>
      <section>
        <Words firm>{working.length ? `At work in ${step_names[action]}` : `Nobody is at work in ${step_names[action]}`}</Words>
        <div class="list">{working.slice(0, rows_most).map((run, k, all) => <Row key={run.id} href={to_inside('run', run.id)} lead={<Agent size={28} does={step_names[action]!} seed={run.id} />} title={file_of(run)} note={run.title ?? ''} end={<Words kind="small" tone="quiet">{span(now - since(run))}</Words>} last={k === all.length - 1} />)}</div>
        {working.length > rows_most && <Words kind="small" tone="quiet">{`and ${working.length - rows_most} more`}</Words>}
      </section>
      <section>
        <Words firm>{waiting.length ? `Waiting for ${step_names[action]}, the oldest first` : `Nothing waits for ${step_names[action]}`}</Words>
        <div class="list">{waiting.slice(0, rows_most).map((row, k, all) => <Row key={row.id} href={row.run ? to_inside('run', row.run) : row.file ? to_inside('file', row.file) : ''} title={row.title || base(row.file ?? '')} note={`${row.title && row.file ? `${base(row.file)}, ` : ''}found ${ago(row.found_ms, now)}`} end={row.harm ? <State kind={severity_of(row.harm)} /> : <span />} last={k === all.length - 1} />)}</div>
        {waiting.length > rows_most && <Words kind="small" tone="quiet">{`and ${waiting.length - rows_most} more`}</Words>}
      </section>
    </div>
  )
}

export function Pipeline({ facts, now, narrow }: { facts: Facts; now: number; narrow: boolean }) {
  const [open, turn] = useState('')
  const stops = useMemo(() => stops_of(facts, now), [facts, now])
  const usual = useMemo(() => usual_of(facts, now), [facts, now])
  const taken = facts.yard.active.length
  const places = facts.yard.places ?? 0
  const crew = narrow ? crew_narrow : crew_wide
  const chosen = stops.find(({ action }) => action === open)
  return (
    <div class="full">
      <div class="title">
        <div><Words kind="title">The pipeline</Words><Words kind="small" tone="quiet">Each small square is work waiting to be picked up, and each agent is at work. Press a station to see both.</Words></div>
        <div class="load">
          {places > 0 && <Seats taken={Math.min(taken, places)} places={places} />}
          <Words kind="small" firm tone="work">{places ? `${taken} of ${places} places in use` : many(taken, 'agent at work', 'agents at work')}</Words>
          <Words kind="small" tone="quiet">{`${usual} on average over the last hour`}</Words>
        </div>
      </div>
      <ol class="metro">
        {stops.map(({ action, waiting, working }) => {
          const name = step_names[action]!
          const is_stuck = waiting.length > 0 && !working.length
          return (
            <li key={action} data-on={working.length ? '' : undefined}>
              <div class="queue" aria-hidden="true">{waiting.slice(0, queue_most).map((row) => <i key={row.id} data-harm={row.harm ? severity_of(row.harm) : 'unrated'} />)}</div>
              <button class="stop" onClick={() => turn(open === action ? '' : action)} aria-expanded={open === action} aria-label={`${name}: ${waiting.length} waiting, ${working.length} at work`}><i /></button>
              <button class="sign" onClick={() => turn(open === action ? '' : action)} tabIndex={-1}>
                <Words firm>{name}</Words>
                {!narrow && <Words kind="small" tone="quiet">{stage_means[action]!}</Words>}
                <Words kind="small" firm tone={is_stuck ? 'bug' : 'ink'}>{waiting.length ? `${waiting.length} waiting${is_stuck ? ', nobody on it' : ''}` : 'Nothing waiting'}</Words>
              </button>
              <div class="platform">
                {working.slice(0, crew).map((run) => <a key={run.id} href={to_inside('run', run.id)} title={`${file_of(run)}, ${span(now - since(run))}`} aria-label={`${name}: ${file_of(run)}`}><Agent size={28} does={name} wears={name} seed={run.id} /></a>)}
                {working.length > crew && <Words kind="small" firm tone="work">{`+${working.length - crew}`}</Words>}
              </div>
            </li>
          )
        })}
      </ol>
      {chosen && <Inside stop={chosen} now={now} />}
    </div>
  )
}
