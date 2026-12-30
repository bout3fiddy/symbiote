import { useMemo, useRef } from 'preact/hooks'
import type { Seats, Spot } from '../crowd'
import { seat } from '../crowd'
import type { Facts } from '../facts'
import { base, file_of, many, since, span, step_names } from '../facts'
import { severities, severity_of } from '../health'
import { to_inside } from '../links'
import { Agent, Passenger, Words } from '../parts'
import type { Box, Stop } from '../queue'
import { pile } from '../queue'
import type { BugRow, Run } from '../store'

type Chunk = { id: number; stop: number; run: Run | undefined; file: string; bugs: BugRow[] }
type Heap = { id: number; name: string; said: string; href: string; loose: BugRow[]; chunks: Chunk[] }
type Placed = { chunk: Chunk; x: number }

const [heaps_wide, heaps_narrow] = [6, 4]
const [bug, bug_step, across_most, high_most] = [12, 14, 4, 2]
const [frame, body, beside, apart] = [8, 26, 14, 12]
const more_room = 30
const label_room = 46
const [column_least, phone_most] = [140, 500]
const [row_wide, row_narrow] = [48, 92]
const no_rule = 0

const columns_of = (count: number) => Math.min(across_most, Math.ceil(count / (count > across_most ? high_most : 1)))
const width_of = ({ run, bugs }: Chunk) => (run ? body + beside : 0) + columns_of(bugs.length) * bug_step - (bug_step - bug) + frame
const size_of = ({ loose, chunks }: Heap) => loose.length + chunks.reduce((sum, { bugs }) => sum + bugs.length, 0)
const held_in = ({ chunks }: Heap) => chunks.filter(({ run }) => run).length
const worst_of = ({ loose, chunks }: Heap) => Math.min(...[...loose, ...chunks.flatMap(({ bugs }) => bugs)].map(({ harm }) => severities.indexOf(severity_of(harm))))

function chunks_of(facts: Facts, stops: Stop[]): Chunk[] {
  const by_id = new Map(facts.yard.rows.map((row) => [row.id, row]))
  const row_of = (id: number) => by_id.get(facts.yard.runs.get(id)?.row ?? 0) ?? []
  const leads = new Map(facts.every.flatMap((run) => (run.with ?? []).map((id) => [id, run.id] as const)))
  const from = stops.findIndex(({ action }) => action === pile) + 1
  return stops.slice(from).flatMap(({ waiting, working }, k): Chunk[] => {
    const stop = from + k
    const held = working.map((run): Chunk => {
      const bugs = [run.id, ...(run.with ?? [])].flatMap(row_of)
      return { id: run.id, stop, run, file: run.file, bugs }
    })
    const rest = new Map<number, Chunk>()
    for (const { row, file } of waiting) {
      const id = leads.get(row.run ?? 0) ?? row.run ?? -row.id
      const own = rest.get(id)
      if (own) own.bugs.push(row)
      else rest.set(id, { id, stop, run: undefined, file, bugs: [row] })
    }
    return [...held.filter(({ bugs }) => bugs.length), ...rest.values()]
  })
}

function rule_of({ bugs }: Chunk): number {
  const [first] = bugs
  const is_tied = bugs.length > 1 && first?.rule && bugs.every(({ rule }) => rule === first.rule) && bugs.some(({ file }) => file !== first.file)
  return is_tied ? first.rule! : no_rule
}

function heaps_of(facts: Facts, stops: Stop[], boxes: Box[], names: Map<number, string>): Heap[] {
  const all = new Map<string, Heap>()
  const heap = (rule: number, file: string) => {
    const key = rule ? `rule ${rule}` : file
    const name = rule ? names.get(rule) ?? 'Same rule' : base(file) || 'No file'
    const old = all.get(key) ?? { id: 0, name, said: rule ? name : file || name, href: rule ? to_inside('rule', rule) : file ? to_inside('file', file) : '', loose: [], chunks: [] }
    all.set(key, old)
    return old
  }
  for (const { rule, file, waits } of boxes) heap(rule ?? no_rule, file).loose.push(...waits.map(({ row }) => row))
  for (const chunk of chunks_of(facts, stops)) heap(rule_of(chunk), chunk.file).chunks.push(chunk)
  const heaps = [...all.values()].map((each) => ({ ...each, id: Math.min(...each.loose.map(({ id }) => id), ...each.chunks.flatMap(({ bugs }) => bugs.map(({ id }) => id))) }))
  return heaps.sort((a, b) => held_in(b) - held_in(a) || size_of(b) - size_of(a) || worst_of(a) - worst_of(b) || a.id - b.id)
}

function fit(chunks: Chunk[], left: number, right: number, least: number): { placed: Placed[]; more: number; end: number } {
  const placed: Placed[] = []
  let x = left
  for (const [k, chunk] of chunks.entries()) {
    const wide = Math.max(least, width_of(chunk))
    if (x + wide + (k < chunks.length - 1 ? more_room : 0) > right && k > 0) break
    placed.push({ chunk, x })
    x += wide + apart
  }
  return { placed, more: chunks.length - placed.length, end: x }
}

function Bugs({ bugs, most }: { bugs: BugRow[]; most: number }) {
  return <>{bugs.slice(0, most).map((row) => <Passenger key={row.id} size={bug} harm={severity_of(row.harm)} seed={row.id} />)}</>
}

function Loose({ bugs, left, wide }: { bugs: BugRow[]; left: number; wide: number }) {
  const across = Math.max(1, Math.floor((wide - more_room) / bug_step))
  const most = across * high_most
  const columns = Math.min(across, Math.ceil(bugs.length / high_most))
  return <span class="loose" style={{ left, gridTemplateColumns: `repeat(${Math.max(1, columns)}, ${bug}px)`, gridTemplateRows: `repeat(${bugs.length > 1 ? high_most : 1}, ${bug}px)` }}><Bugs bugs={bugs} most={most} />{bugs.length > most && <span class="extra"><Words kind="small" firm tone="quiet">{`+${bugs.length - most}`}</Words></span>}</span>
}

function Held({ placed: { chunk, x }, step, now, named }: { placed: Placed; step: string; now: number; named: boolean }) {
  const { run, bugs, id } = chunk
  const says = `${step}: ${many(bugs.length, 'bug')}${bugs.length > 1 ? ' together' : ''}, ${run ? `${file_of(run)}${now ? `, ${span(now - since(run))}` : ''}` : 'waiting'}`
  return (
    <a class="chunk" data-on={run ? '' : undefined} data-run={run?.id} {...(id > 0 ? { href: to_inside('run', id) } : {})} title={says} aria-label={says} style={{ transform: `translateX(${x}px)` }}>
      {run && <Agent size={body} does={step} wears={step} seed={id} />}
      <span class="frame" style={{ gridTemplateColumns: `repeat(${columns_of(bugs.length)}, ${bug}px)` }}><Bugs bugs={bugs} most={across_most * high_most} /></span>
      {named && <span class="at"><Words kind="small" tone={run ? 'work' : 'quiet'}>{step}</Words></span>}
    </a>
  )
}

export function Chunks({ facts, stops, boxes, names, spots, now }: { facts: Facts; stops: Stop[]; boxes: Box[]; names: Map<number, string>; spots: Spot[]; now: number }) {
  const flows = Math.min(...spots.slice(1).map(({ left }, k) => left - spots[k]!.left)) < column_least
  const right = Math.max(...spots.map((each) => each.right))
  const heaps = useMemo(() => heaps_of(facts, stops, boxes, names), [stops, boxes, names])
  const seats = useRef<Seats>([])
  const high = right < phone_most ? heaps_narrow : heaps_wide
  seats.current = seat(seats.current.slice(0, high), heaps.slice(0, high).map(({ id }) => id))
  const by_id = new Map(heaps.map((heap) => [heap.id, heap]))
  const piled = stops.findIndex(({ action }) => action === pile)
  const spot = spots[piled]
  if (!spot) return null
  const more = heaps.length - high
  const steps = stops.slice(piled + 1).map(({ action }, k) => ({ name: step_names[action]!, stop: piled + 1 + k }))
  return (
    <div class="chunks" data-flows={flows ? '' : undefined}>
      <div class="heads">
        <Words kind="title">Piles</Words>
        {!flows && [{ name: 'Waiting', stop: piled }, ...steps].map(({ name, stop }) => <span key={stop} style={{ left: spots[stop]!.left }}><Words kind="small" firm>{name}</Words></span>)}
      </div>
      {Array.from({ length: high }, (_, k) => {
        const heap = by_id.get(seats.current[k] ?? -1)
        const loose = heap?.loose ?? []
        const start = flows ? (loose.length ? Math.ceil(Math.min(loose.length, 2 * across_most) / high_most) * bug_step + (loose.length > 2 * across_most ? more_room : 0) + apart : 0) : 0
        const rows = flows
          ? [{ stop: 0, ...fit(heap?.chunks ?? [], start, right, label_room) }]
          : steps.map(({ stop }) => ({ stop, ...fit((heap?.chunks ?? []).filter((each) => each.stop === stop), spots[stop]!.left, spots[stop]!.right, 0) }))
        return (
          <div key={k} class="heap-row" style={{ height: flows ? row_narrow : row_wide }}>
            {heap && <a class="heap-name" {...(heap.href ? { href: heap.href } : {})} title={`${heap.said}: ${many(size_of(heap), 'bug')}`}><Words firm cut>{heap.name}</Words><Words firm>{String(size_of(heap))}</Words></a>}
            <div class="lane">
              {heap && !flows && <span class="track" style={{ left: spot.left, right: 0 }} />}
              {heap && <Loose bugs={loose} left={flows ? 0 : spot.left} wide={flows ? across_most * bug_step + more_room : spot.right - spot.left} />}
              {rows.flatMap(({ placed }) => placed).sort((a, b) => a.chunk.id - b.chunk.id).map((placed) => <Held key={placed.chunk.id} placed={placed} step={step_names[stops[placed.chunk.stop]!.action]!} now={now} named={flows} />)}
              {rows.map(({ stop, more: hidden, end }) => hidden > 0 && <span key={stop} class="hidden" style={{ left: end - apart + beside }}><Words kind="small" firm tone="quiet">{`+${hidden}`}</Words></span>)}
            </div>
          </div>
        )
      })}
      <span class="more-of"><Words kind="small" firm tone="quiet">{more > 0 ? `+${more}` : ''}</Words></span>
    </div>
  )
}
