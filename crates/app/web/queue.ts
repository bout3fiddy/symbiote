import type { Facts } from './facts'
import { action_of, leads_of, order, tries } from './facts'
import type { BugRow, Run, Step, Yard } from './store'

export type Wait = { row: BugRow; action: string; from_ms: number; until_ms: number; title: string; file: string }
type Stay = { run: Run; action: string; from_ms: number; until_ms: number }
export type Log = { waits: Wait[]; stays: Stay[]; landed: number[] }
export type Stop = { action: string; waiting: Wait[]; working: Run[] }

export const pile = 'pile'
export const stops = order.flatMap((action) => (action === 'repair' ? [pile, action] : [action]))
const place = (action: string) => (order.includes(action) ? action : 'hunt')
const covers = (at: number) => ({ from_ms, until_ms }: { from_ms: number; until_ms: number }) => from_ms <= at && at < until_ms

const shareable = new Set(['repair', 'verify', 'review'])
const share_of = ({ action, started_ms }: Step) => `${action} ${started_ms}`

function lengths_of(runs: Run[]): Map<string, number> {
  const all = new Map<string, number>()
  for (const step of runs.flatMap(tries)) if (shareable.has(step.action)) all.set(share_of(step), (all.get(share_of(step)) ?? 0) + (step.ms ?? 0))
  return all
}

function stays_of(run: Run, is_live: boolean, lengths: Map<string, number>): Stay[] {
  const steps = tries(run).filter(({ action }) => order.includes(action) || action === 'baseline')
  const stays = steps.map((step) => ({ run, action: place(step.action), from_ms: step.started_ms, until_ms: step.started_ms + (lengths.get(share_of(step)) ?? step.ms ?? 0) })).sort((a, b) => a.from_ms - b.from_ms)
  if (!is_live) return stays
  const last = stays.pop()
  return [...stays, { run, action: action_of(run), from_ms: last?.from_ms ?? run.started_ms, until_ms: Infinity }]
}

function waits_of(row: BugRow, stays: Stay[], is_taken: boolean, step: string, now: number): Wait[] {
  const run = stays.at(-1)?.run
  const said = { row, title: row.title || run?.title || '', file: row.file ?? run?.file ?? '' }
  const waits: Wait[] = []
  let is_drafted = false
  const stop = (action: string) => (action === 'repair' && !is_drafted ? pile : action)
  let from_ms = row.found_ms
  for (const stay of stays) {
    if (stay.from_ms > from_ms) waits.push({ ...said, action: stop(stay.action), from_ms, until_ms: stay.from_ms })
    from_ms = Math.max(from_ms, stay.until_ms)
    is_drafted ||= stay.action === 'repair'
  }
  if (row.is_over && (row.outcome === 'landed' || stays.at(-1)?.action === 'publish')) waits.push({ ...said, action: 'publish', from_ms, until_ms: row.settled_ms ?? from_ms })
  if (!row.is_over && !is_taken && (row.rests_until_ms ?? 0) <= now) waits.push({ ...said, action: stop(place(step)), from_ms: Math.min(from_ms, now), until_ms: Infinity })
  return waits
}

const by_start = (a: Stay, b: Stay) => a.from_ms - b.from_ms

export function log_of(facts: Facts, now: number): Log {
  const live = new Set(facts.yard.active)
  const going = new Set(facts.going.map(({ id }) => id))
  const lengths = lengths_of(facts.every)
  const every = facts.every.flatMap((run) => stays_of(run, going.has(run.id), lengths))
  const by_run = new Map<number, Stay[]>()
  for (const stay of every) by_run.set(stay.run.id, [...(by_run.get(stay.run.id) ?? []), stay])
  const by_row = new Map<number, Stay[]>()
  for (const stay of every) if (stay.run.row !== null) by_row.set(stay.run.row, [...(by_row.get(stay.run.row) ?? []), stay])
  const leads = leads_of(facts)
  const steps = new Map(facts.yard.rows.map(({ run, step }) => [run, step]))
  const waits = facts.yard.rows.flatMap((row) => {
    const lead = row.is_over ? undefined : leads.get(row.run ?? 0)
    const own = (by_row.get(row.id) ?? []).sort(by_start)
    const shared = lead ? (by_run.get(lead.id) ?? []).sort(by_start) : []
    const drafted = shared.findIndex(({ action }) => action === 'repair')
    return waits_of(row, drafted < 0 ? own : [...own, ...shared.slice(drafted)], live.has(lead?.id ?? row.run ?? 0), (lead ? steps.get(lead.id) : row.step) ?? '', now)
  })
  const landed = facts.yard.rows.filter(({ outcome }) => outcome === 'landed').map(({ settled_ms }) => settled_ms ?? 0)
  const once = new Map(every.map((stay) => [stay.until_ms === Infinity ? `${stay.run.id}` : `${stay.action} ${stay.from_ms} ${stay.until_ms}`, stay]))
  return { waits, stays: [...once.values()], landed }
}

export const landed_in = ({ landed }: Log, from: number, to: number) => landed.filter((ms) => ms > from && ms <= to).length

export function stops_at({ waits, stays }: Pick<Log, 'waits' | 'stays'>, at: number): Stop[] {
  const [waiting, working] = [waits.filter(covers(at)).sort((a, b) => a.from_ms - b.from_ms), stays.filter(covers(at)).sort((a, b) => b.from_ms - a.from_ms)]
  return stops.map((action) => ({ action, waiting: waiting.filter((each) => each.action === action), working: working.filter((each) => each.action === action).map(({ run }) => run) }))
}

export type Box = { id: number; file: string; waits: Wait[]; rule?: number | undefined; leaves_ms?: number | undefined }
export const box_most = 3

const box_of = (file: string, waits: Wait[]): Box => ({ id: Math.min(...waits.map(({ row }) => row.id)), file, waits })

export function boxes_of(waits: Wait[], known: Yard['piles']): Box[] {
  const by_id = new Map(waits.map((wait) => [wait.row.id, wait]))
  const boxes = (known?.piles ?? []).flatMap(({ tie, rule, leaves_ms, bugs }): Box[] => {
    const own = bugs.flatMap((id) => by_id.get(id) ?? [])
    for (const { row } of own) by_id.delete(row.id)
    return own.length ? [{ ...box_of(own[0]!.file, own), rule: tie === 'rule' ? rule ?? undefined : undefined, leaves_ms: leaves_ms ?? undefined }] : []
  })
  const files = new Map<string, Wait[]>()
  for (const wait of by_id.values()) {
    if (wait.row.harm === 'critical') boxes.push(box_of(wait.file, [wait]))
    else files.set(wait.file, [...(files.get(wait.file) ?? []), wait])
  }
  for (const [file, own] of files) for (let k = 0; k < own.length; k += box_most) boxes.push(box_of(file, own.slice(k, k + box_most)))
  return boxes.sort((a, b) => b.waits.length - a.waits.length || a.waits[0]!.from_ms - b.waits[0]!.from_ms)
}
