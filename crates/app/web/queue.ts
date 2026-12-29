import type { Facts } from './facts'
import { action_of, order, tries } from './facts'
import type { BugRow, Run } from './store'

export type Wait = { row: BugRow; action: string; from_ms: number; until_ms: number; title: string; file: string }
type Stay = { run: Run; action: string; from_ms: number; until_ms: number }
export type Log = { waits: Wait[]; stays: Stay[]; landed: number[] }
export type Stop = { action: string; waiting: Wait[]; working: Run[] }

const place = (action: string) => (order.includes(action) ? action : 'hunt')
const covers = (at: number) => ({ from_ms, until_ms }: { from_ms: number; until_ms: number }) => from_ms <= at && at < until_ms

function stays_of(run: Run, is_live: boolean): Stay[] {
  const steps = tries(run).filter(({ action }) => order.includes(action) || action === 'baseline')
  const stays = steps.map((step) => ({ run, action: place(step.action), from_ms: step.started_ms, until_ms: step.started_ms + (step.ms ?? 0) })).sort((a, b) => a.from_ms - b.from_ms)
  if (!is_live) return stays
  const last = stays.pop()
  return [...stays, { run, action: action_of(run), from_ms: last?.from_ms ?? run.started_ms, until_ms: Infinity }]
}

function waits_of(row: BugRow, stays: Stay[], is_taken: boolean, now: number): Wait[] {
  const run = stays.at(-1)?.run
  const said = { row, title: row.title || run?.title || '', file: row.file ?? run?.file ?? '' }
  const waits: Wait[] = []
  let from_ms = row.found_ms
  for (const stay of stays) {
    if (stay.from_ms > from_ms) waits.push({ ...said, action: stay.action, from_ms, until_ms: stay.from_ms })
    from_ms = Math.max(from_ms, stay.until_ms)
  }
  if (row.is_over && stays.at(-1)?.action === 'publish') waits.push({ ...said, action: 'publish', from_ms, until_ms: row.settled_ms ?? from_ms })
  if (!row.is_over && !is_taken && (row.rests_until_ms ?? 0) <= now) waits.push({ ...said, action: place(row.step ?? ''), from_ms: Math.min(from_ms, now), until_ms: Infinity })
  return waits
}

export function log_of(facts: Facts, now: number): Log {
  const live = new Set(facts.yard.active)
  const going = new Set(facts.going.map(({ id }) => id))
  const stays = facts.every.flatMap((run) => stays_of(run, going.has(run.id)))
  const by_row = new Map<number, Stay[]>()
  for (const stay of stays) if (stay.run.row !== null) by_row.set(stay.run.row, [...(by_row.get(stay.run.row) ?? []), stay])
  const waits = facts.yard.rows.flatMap((row) => waits_of(row, (by_row.get(row.id) ?? []).sort((a, b) => a.from_ms - b.from_ms), live.has(row.run ?? 0), now))
  const landed = facts.yard.rows.filter(({ outcome }) => outcome === 'landed').map(({ settled_ms }) => settled_ms ?? 0)
  return { waits, stays, landed }
}

export const landed_in = ({ landed }: Log, from: number, to: number) => landed.filter((ms) => ms > from && ms <= to).length

export function stops_at({ waits, stays }: Pick<Log, 'waits' | 'stays'>, at: number): Stop[] {
  const [waiting, working] = [waits.filter(covers(at)).sort((a, b) => a.from_ms - b.from_ms), stays.filter(covers(at)).sort((a, b) => b.from_ms - a.from_ms)]
  return order.map((action) => ({ action, waiting: waiting.filter((each) => each.action === action), working: working.filter((each) => each.action === action).map(({ run }) => run) }))
}
