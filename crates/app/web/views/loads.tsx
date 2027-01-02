import { useMemo, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { base, bug_at, facts_of, is_lost, many, span, step_names } from '../facts'
import { doing } from '../focus'
import { severity_names, severity_of } from '../health'
import { root_of, to_inside, to_view } from '../links'
import { Agent, Empty, Figure, Passenger, Row, State, Words } from '../parts'
import type { Jam, Rest, Stop } from '../queue'
import { jam_of, log_of, pile, rests_at, stops_at, wakes_ms } from '../queue'
import type { Yard } from '../store'
import { use_woken } from '../woken'

const rests_most = 6
export const named = (action: string) => (action === pile ? 'Piles' : step_names[action]!)
const wakes_in = (rest: Rest, at: number) => (wakes_ms(rest) > at ? `in ${span(wakes_ms(rest) - at)}` : 'due now')

export const link_of = ({ bugs, yard }: Facts, { run }: Rest) => (bug_at(bugs, run) ? to_inside('bug', run) : yard.runs.has(run) ? to_inside('run', run) : '')

function Rests({ facts, rests, at }: { facts: Facts; rests: Rest[]; at: number }) {
  return (
    <section class="rests" id="rests">
      <div>{rests.slice(0, rests_most).map((rest, k, all) => <Row key={rest.row.id} href={link_of(facts, rest)} lead={<Passenger size={18} harm="unrated" tired />} title={rest.title || base(rest.file)} note={[severity_names[severity_of(rest.row.harm)], named(rest.step), base(rest.file)].filter(Boolean).join(', ')} end={<Words kind="small" tone="quiet">{wakes_in(rest, at)}</Words>} last={k === all.length - 1} />)}</div>
      <a class="link" href={to_view('bugs/resting')}><Words kind="small" firm>{rests.length > rests_most ? `All ${rests.length} resting bugs` : 'Resting bugs'}</Words></a>
    </section>
  )
}

export function Loads({ facts, stops, rests, jam, taken, places, at, lost, plays = false }: { facts: Facts; stops: Stop[]; rests: Rest[]; jam: Jam; taken: number; places: number; at: number; lost: boolean; plays?: boolean }) {
  const [is_asked, ask] = useState(false)
  const is_open = is_asked && !plays
  if (lost) return <Empty title="Not known right now" body="Symbiote tries again by itself." mood="asleep" />
  const waiting = stops.reduce((sum, stop) => sum + stop.waiting.length, 0)
  const step = named(jam.action === pile ? 'repair' : jam.action)
  const queue = !waiting ? 'waiting' : jam.is_backed ? `waiting, ${jam.waiting} backed up before ${step}` : `waiting, most before ${step}`
  const learning = taken - stops.reduce((sum, stop) => sum + stop.working.length, 0)
  const crew = !taken && waiting ? 'nobody at work' : `at work${learning > 0 ? `, ${learning} on the rules` : ''}${places ? `, of ${many(places, 'place')}` : ''}`
  const next = rests.find((rest) => wakes_ms(rest) > at) ?? rests[0]
  const rest = <><Passenger size={18} harm="unrated" tired /><Figure tone="quiet" value={String(rests.length)} label={next ? `resting, next ${wakes_in(next, at)}` : 'resting'} /></>
  return (
    <div class="loads">
      <div data-backed={jam.is_backed ? '' : undefined} title="Bugs that could go on now"><Passenger size={18} harm={!waiting ? 'unrated' : jam.is_backed ? 'high' : 'medium'} /><Figure tone={jam.is_backed ? 'bug' : 'ink'} value={String(waiting)} label={queue} /></div>
      <div><Agent size={20} mood={taken ? 'awake' : 'asleep'} /><Figure tone={taken ? 'work' : waiting ? 'bug' : 'quiet'} value={String(taken)} label={crew} /></div>
      {rests.length ? <button onClick={() => ask(!is_open)} aria-expanded={is_open} aria-controls="rests" title="Bugs that wait for a set time. No agent can take them yet">{rest}<svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true"><path d={is_open ? 'M1 9L6 3L11 9' : 'M1 3L6 9L11 3'} /></svg></button> : <div>{rest}</div>}
      {is_open && rests.length > 0 && <Rests facts={facts} rests={rests} at={at} />}
    </div>
  )
}

export function Cut({ retry }: { retry: () => void }) {
  return <div class="cut" role="status"><Empty title="Part of this page did not arrive" body="What you see goes on working. If Retry does not help, load the page again." mood="asleep" /><button class="more" onClick={retry}><Words kind="small" firm>Retry</Words></button></div>
}

export function Landing({ names, yards, now, retry }: { names: string[]; yards: Yard[]; now: number; retry?: (() => void) | undefined }) {
  const known = useMemo(() => new Map(yards.map((yard) => [yard.project, facts_of(yard)])), [yards.map((y) => `${y.project} ${y.boot} ${y.version}`).join()])
  return (
    <div class="grid">
      {retry && <div class="full"><Cut retry={retry} /></div>}
      <div class="full"><div class="list">{names.map((name, k) => {
        const facts = known.get(name)
        const said = facts ? doing(facts, now) : { kind: 'quiet' as const, word: 'Opening', note: '' }
        return <Row key={name} href={`${root_of(name)}/now`} title={name} note={said.note} end={<State kind={said.kind} word={said.word} />} last={k === names.length - 1} />
      })}</div></div>
    </div>
  )
}

export function Opening({ facts, now, here, retry }: { facts: Facts; now: number; here: boolean; retry?: (() => void) | undefined }) {
  const log = use_woken(facts, now, () => log_of(facts, now))
  const stops = useMemo(() => stops_at(log, now), [log, now])
  const taken = facts.yard.active.length
  return (
    <div class="grid">
      <div class="full pipeline"><div class="title"><a class="plain" href={to_view('now')}><Words kind="title">Pipeline</Words></a></div><Loads facts={facts} stops={stops} rests={rests_at(log, now)} jam={jam_of(stops, taken, facts.yard.places ?? 0)} taken={taken} places={facts.yard.places ?? 0} at={now} lost={is_lost(facts.yard) && !facts.yard.rows.length} /></div>
      <div class="full">{retry ? <Cut retry={retry} /> : <Empty title="Opening the whole history" body={here ? 'The pipeline is up to date already.' : 'It goes on once Symbiote can be reached.'} mood={here ? 'awake' : 'asleep'} />}</div>
    </div>
  )
}
