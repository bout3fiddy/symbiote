import type { ComponentChildren } from 'preact'
import { useEffect, useMemo, useRef, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { base, file_of, is_lost, many, since, span, stage_means, stages, step_names, time } from '../facts'
import { title_of } from '../invariants'
import { to_inside } from '../links'
import { Agent, Band, Lines, Row, Words } from '../parts'
import type { Box, Stop } from '../queue'
import { box_most, boxes_of, jam_of, landed_in, log_of, pile, rests_at, stops_at } from '../queue'
import type { Seats as Seated } from '../crowd'
import { Crowd, depth_of, is_roomy, large, plain, seat, stack_depth, stacks_in, use_spots } from '../crowd'
import type { Run } from '../store'
import { minute_ms } from '../store'
import { Branch, Waiting } from './branch'
import type { Heap } from './chunks'
import { Chunks, heaps_of, size_of } from './chunks'
import type { Tag } from '../ties'
import { alone, chunk_of, tags_of } from '../ties'
import { Journey } from './journey'
import { Loads } from './loads'
import { Press } from './press'
import { use_woken } from '../woken'

const hour_ms = 60 * minute_ms
const moments = 96
const moment_ms = 15 * minute_ms
const play_ms = 48_000
const beats = 4
const queue_top = 14
const [crew_wide, crew_tight, tight_under] = [6, 4, 110]
const crew_narrow = 3
const [names_wide, names_narrow] = [4, 3]
const large_from = 140

function Seats({ taken, places }: { taken: number; places: number }) {
  return <span class="seats" role="img" aria-label={`${taken} of ${places} places in use`}>{Array.from({ length: places }, (_, k) => <i key={k} data-on={k < taken ? '' : undefined} />)}</span>
}

function Aboard({ stop, now, is_past }: { stop: Stop; now: number; is_past: boolean }) {
  const { action, working } = stop
  if (!working.length) return <></>
  return (
    <section class="twig-list" data-twig="">
      {working.map((run, k, all) => <div key={run.id} data-run={run.id}><Row href={to_inside('run', run.id)} lead={<Agent size={28} does={step_names[action]!} wears={step_names[action]!} seed={run.id} />} title={base(run.file)} note="" end={is_past ? <span /> : <Words kind="small" tone="quiet">{span(now - since(run))}</Words>} last={k === all.length - 1} /></div>)}
    </section>
  )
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

function Change({ by, more_is_good = false, is_calm = false }: { by: number; more_is_good?: boolean; is_calm?: boolean }) {
  if (!by) return null
  return <span class="change" data-calm={is_calm ? '' : undefined} data-good={by > 0 === more_is_good ? '' : undefined}><svg width="10" height="10" viewBox="0 0 10 10"><path d={by > 0 ? 'M5 1L10 9H0Z' : 'M5 9L0 1H10Z'} fill="currentColor" /></svg><Words kind="small" firm tone={is_calm ? 'quiet' : by > 0 === more_is_good ? 'good' : 'bug'}>{String(Math.abs(by))}</Words></span>
}

function Landed({ count }: { count: number }) {
  return <span class="landed"><svg width="12" height="12" viewBox="0 0 12 12"><path d="M1 6.5L4.5 10L11 2.5" fill="none" stroke="currentColor" stroke-width="2.5" /></svg><Words kind="small" firm tone="good">{String(count)}</Words></span>
}

const turned = (by: number) => (by ? `${Math.abs(by)} ${by > 0 ? 'more' : 'fewer'}` : 'the same')

function Platform({ name, working, cells, stuck, now, followed, count }: { followed: number; count: (run: Run) => number; name: string; working: Run[]; cells: number; stuck: boolean; now: number }) {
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
        const together = last ? count(last) : 0
        return last ? <a key={k} data-run={run?.id} data-followed={run?.id === followed ? '' : undefined} data-off={run ? undefined : ''} tabIndex={run ? 0 : -1} aria-hidden={!run} href={to_inside('run', last.id)} title={`${file_of(last)}${together > 1 ? `, ${together} bugs together` : ''}${now ? `, ${span(now - since(last))}` : ''}`} aria-label={`${name}: ${file_of(last)}`}><Agent size={28} does={name} wears={name} seed={k * 7 + 1} /></a> : <span key={k} />
      })}
      <span class="more-of"><Words kind="small" firm tone="work">{more > 0 ? `+${more}` : ''}</Words></span>
      {stuck && <span class="nobody" role="img" aria-label="Nobody on it" title="Nobody on it" />}
    </div>
  )
}

function Piled({ heaps, most }: { heaps: Heap[]; most: number }) {
  const rows = [...heaps].sort((a, b) => Number(a.key === alone.key) - Number(b.key === alone.key) || size_of(b) - size_of(a))
  const more = rows.length - most
  return (
    <div class="piled">
      {rows.slice(0, most).map((heap) => <a key={heap.key} {...(heap.href ? { href: heap.href } : {})} title={`${heap.said}: ${many(size_of(heap), 'bug')}, ${heap.loose.length} waiting`}><Words kind="small" cut>{heap.name}</Words><Words kind="small" firm>{`${heap.loose.length} of ${size_of(heap)}`}</Words></a>)}
      {more > 0 && <span class="more-of"><Words kind="small" firm tone="quiet">{`+${more}`}</Words></span>}
    </div>
  )
}

function use_slots(boxes: Box[], high: number): Seated {
  const slots = useRef<Seated>([])
  slots.current = seat(slots.current, boxes.map(({ id }) => id))
  return Array.from({ length: high }, (_, k) => slots.current[k] ?? null)
}

export function Pipeline({ facts, now, narrow, ends, chart }: { facts: Facts; now: number; narrow: boolean; ends: Record<string, ComponentChildren>; chart: (ids: number[] | null, lit: string[], at?: string, does?: string) => ComponentChildren }) {
  const [open, turn] = useState('')
  const [moment, move] = useState(moments)
  const [plays, play] = useState(false)
  const line = useRef<HTMLDivElement>(null)
  const spots = use_spots(line)
  const is_past = moment < moments
  const held = useRef(now)
  if (!is_past) held.current = now
  const log = use_woken(facts, now, () => log_of(facts, now))
  const day = useMemo(() => Array.from({ length: moments + 1 }, (_, k) => {
    const from = held.current - (moments - k) * moment_ms
    return { from, stops: stops_at(log, from) }
  }), [log])
  use_play(plays, moment, move, play)
  useEffect(() => {
    if (!plays || !narrow) return
    turn('')
    follow(0)
  }, [plays])
  const beat = is_past ? Math.floor(moment * beats) / beats : moments
  const at = held.current - (moments - beat) * moment_ms
  const stops = useMemo(() => stops_at(log, at), [log, at])
  const before = useMemo(() => stops_at(log, at - hour_ms), [log, at])
  const most = useMemo(() => stops.map(({ action }, k) => (action === pile ? 0 : Math.max(...day.map((each) => each.stops[k]!.waiting.length)))), [day])
  const wide_of = (k: number) => (spots[k] ? spots[k]!.right - spots[k]!.left : 160)
  const grow = !narrow && spots.length > 0 && wide_of(0) >= large_from && most.every((count, k) => is_roomy(count, wide_of(k))) ? large : plain
  const deep = most.map((count, k) => (narrow ? 0 : queue_top) + (stops[k]!.action === pile ? stack_depth(grow) : depth_of(count, wide_of(k), grow, !narrow)) + 6)
  const deepest = Math.max(...deep)
  const piled = stops.findIndex(({ action }) => action === pile)
  const said = facts.yard.piles?.names
  const names = useMemo(() => new Map(Object.entries(said ?? {}).map(([id, words]) => [Number(id), title_of({ words })])), [said])
  const tags = useMemo(() => (is_past ? new Map<number, Tag>() : tags_of(facts, names)), [facts, names, is_past])
  const boxes = useMemo(() => boxes_of(stops[piled]!.waiting, is_past ? null : facts.yard.piles, tags), [stops, is_past, tags])
  const heaps = useMemo(() => heaps_of(facts, stops, boxes, tags, names, now), [stops, boxes, tags, names])
  const high = stacks_in(wide_of(piled), grow)
  const slots = use_slots(boxes, high)
  const seats = slots.flatMap((id) => {
    const own = boxes.find((box) => box.id === id)?.waits ?? []
    return Array.from({ length: box_most }, (_, k) => own[k]?.row.id ?? null)
  })
  const landed = useMemo(() => ({ now: landed_in(log, at - hour_ms, at), before: landed_in(log, at - 2 * hour_ms, at - hour_ms) }), [log, at])
  const taken = is_past ? stops.reduce((sum, { working }) => sum + working.length, 0) : facts.yard.active.length
  const places = facts.yard.places ?? 0
  const rests = useMemo(() => rests_at(log, at), [log, at])
  const jam = jam_of(stops, taken, places)
  const [followed, follow] = useState(0)
  const kept_at = useRef('')
  const agent = facts.yard.runs.get(followed)
  const agent_at = stops.find(({ waiting, working }) => working.some(({ id }) => id === followed) || waiting.some(({ row }) => row.run === followed))?.action
  if (agent_at && !(narrow && kept_at.current)) kept_at.current = agent_at
  const grown = agent ? kept_at.current : open
  const branch = stops.findIndex(({ action }) => action === grown)
  const crowd = useMemo(() => <Crowd stops={stops} spots={spots} centred={!narrow} held={{ stop: piled, seats }} grow={grow} />, [stops, spots, narrow, seats.join(), grow])
  const metro = useMemo(() => stops.map(({ action, waiting, working, bugs }, k) => {
    const is_pile = action === pile
    const name = is_pile ? 'Piles' : step_names[action]!
    const is_last = action === 'publish'
    const tied = heaps.filter(({ key }) => key !== alone.key)
    const count = is_pile ? waiting.length : bugs
    const is_backed = jam.is_backed && jam.action === action
    const by = is_pile ? waiting.length - before[k]!.waiting.length : is_last ? landed.now - landed.before : bugs - before[k]!.bugs
    const hour = is_last ? `${landed.now} merged in the last hour, ${turned(by)} than the hour before` : `${turned(by)} than an hour ago`
    const says = is_pile ? `Piles: ${many(waiting.length, 'bug')} waiting for a repair to begin, ${turned(by)} than an hour ago. ${many(tied.length, 'pile')} of bugs that belong together` : `${name}, ${stage_means[action]!.toLowerCase()}: ${bugs} here, ${waiting.length} of them waiting, ${many(working.length, 'agent')} at work. ${hour}`
    const press = () => {
      follow(0)
      turn(open === action && !followed ? '' : action)
    }
    const stage = stages.find(({ steps }) => steps[0] === action)
    const busy = stage ? stops.filter((each) => stage.steps.includes(each.action)).reduce((sum, each) => sum + each.working.length, 0) : 0
    return [
      stage && <li key={stage.name} class="stage" style={{ '--from': k + 1, '--steps': stage.steps.length }}><Words kind="title">{stage.name}</Words><span title={`${many(busy, 'agent at work', 'agents at work')}${stage.name === 'Find' && facts.yard.piles ? `, ${many(facts.yard.piles.kept_for_finding, 'place')} kept for it` : ''}`}><Agent size={18} mood={busy ? 'awake' : 'asleep'} /><Words firm tone="work">{String(busy)}</Words></span></li>,
      <li key={action} class="station" data-grown={grown === action ? '' : undefined} data-on={working.length ? '' : undefined} data-pile={is_pile ? '' : undefined} data-end={k === 0 ? 'first' : is_last ? 'last' : undefined}>
        <button class="sign" onClick={press} tabIndex={-1} title={is_backed ? `Backed up. ${says}` : says}>
          <Words firm>{name}</Words>
          <span class="count"><Words kind="figure" tone={is_backed ? 'bug' : 'ink'}>{String(count)}</Words><span class="turns-by" data-off={plays ? '' : undefined}>{is_last && <Landed count={landed.now} />}<Change by={by} more_is_good={is_last} is_calm={!is_last && by > 0 && !waiting.length} /></span></span>
        </button>
        <div class="queue" style={{ height: narrow ? deep[k] : deepest }} />
        <button class="stop" onClick={press} aria-expanded={grown === action} aria-label={is_backed ? `Backed up. ${says}` : says}><i /></button>
        {is_pile ? <Piled heaps={heaps} most={narrow ? names_narrow : names_wide} /> : <Platform count={(run) => chunk_of(facts, run, is_past ? null : now).length} followed={followed} name={name} working={working} cells={narrow ? crew_narrow : wide_of(0) < tight_under ? crew_tight : crew_wide} stuck={!plays && waiting.length > 0 && !working.length} now={is_past ? 0 : now} />}
      </li>,
    ]
  }), [stops, before, landed, open, grown, followed, plays, narrow, wide_of(0) < tight_under, deep.join(), slots.join(), heaps, jam.action, jam.is_backed])
  const piles = <Chunks heaps={heaps} stops={stops} spots={spots} now={is_past ? 0 : now} />
  const here = stops[branch]
  const shown = agent ? <Journey key={followed} facts={facts} run={agent} now={at} is_past={is_past} close={() => follow(0)} chart={chart} />
    : !here ? chart(null, [])
    : grown === pile ? <div data-twig="">{piles}</div>
    : grown === 'publish' ? ends['publish']
    : narrow ? <><Aboard stop={here} now={at} is_past={is_past} />{(here.waiting.length > 0 || !here.working.length) && <Waiting stop={here} now={at} />}{ends[grown]}</>
    : here.working.length ? <>{chart(here.working.map(({ id }) => id), [])}{ends[grown]}</> : <Waiting stop={here} now={at} />
  const pick = (e: MouseEvent) => {
    const id = Number((e.target as Element).closest('[data-run]')?.getAttribute('data-run') ?? 0)
    if (!id || e.metaKey || e.ctrlKey) return
    e.preventDefault()
    e.stopPropagation()
    if (id !== followed) kept_at.current = ''
    follow(id === followed ? 0 : id)
  }
  return (
    <div class="full pipeline" onClickCapture={pick}>
      <div class="title">
        <Words kind="title">Pipeline</Words>
        {is_past && <Words firm tone="quiet">{time(at)}</Words>}
        {places > 0 && <Seats taken={Math.min(taken, places)} places={places} />}
      </div>
      <Loads facts={facts} stops={stops} rests={rests} jam={jam} taken={taken} places={places} at={at} lost={is_lost(facts.yard) && !facts.yard.rows.length} plays={plays} />
      <Past day={day} at={moment} turn={move} plays={plays} play={play} />
      <div class="tracks" ref={line}><div class="deck"><Band pad={false}>{[]}</Band></div><ol class="metro">{metro.map((each, k) => [each, narrow && k === branch && <li key={`${grown} ${followed}`} class="opened"><div class="twigs">{shown}</div></li>])}</ol>{crowd}</div>
      {narrow ? !agent && chart(null, []) : spots.length > 0 && <Branch name={agent ? `run ${followed}` : grown} spots={branch < 0 ? spots.filter((_, k) => stops[k]!.working.length > 0) : [spots[branch]!]} whole={branch >= 0} is_past={is_past}>{shown}</Branch>}
    </div>
  )
}
