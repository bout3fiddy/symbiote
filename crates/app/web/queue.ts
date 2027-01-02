import type { Facts, Shares } from './facts'
import { action_of, leads_of, length_of, order, shares_of, tries } from './facts'
import type { BugRow, Run, Yard } from './store'
import type { Tag } from './ties'
import { alone } from './ties'

export type Wait = { row: BugRow; action: string; from_ms: number; until_ms: number; title: string; file: string }
type Stay = { run: Run; action: string; from_ms: number; until_ms: number; bugs?: number }
export type Rest = Omit<Wait, 'action'> & { step: string; run: number }
export type Log = { waits: Wait[]; stays: Stay[]; rests: Rest[]; landed: number[] }
export type Stop = { action: string; waiting: Wait[]; working: Run[]; bugs: number }

export const pile = 'pile'
export const stops = order.flatMap((action) => (action === 'repair' ? [pile, action] : [action]))
const place = (action: string) => (order.includes(action) ? action : 'hunt')
const covers = (at: number) => ({ from_ms, until_ms }: { from_ms: number; until_ms: number }) => from_ms <= at && at < until_ms

function stays_of(run: Run, is_live: boolean, shares: Shares): Stay[] {
  const steps = tries(run).filter(({ action }) => order.includes(action) || action === 'baseline')
  const stays = steps.map((step) => ({ run, action: place(step.action), from_ms: step.started_ms, until_ms: step.started_ms + length_of(shares, step) })).sort((a, b) => a.from_ms - b.from_ms)
  if (!is_live) return stays
  const last = stays.pop()
  return [...stays, { run, action: action_of(run), from_ms: last?.from_ms ?? run.started_ms, until_ms: Infinity }]
}

function waits_of(row: BugRow, stays: Stay[], is_taken: boolean, step: string, woken_ms: number, now: number): { waits: Wait[]; rests: Rest[] } {
  const run = stays.at(-1)?.run
  const said = { row, title: row.title || run?.title || '', file: row.file ?? run?.file ?? '' }
  const last_run = row.run ?? run?.id ?? 0
  const waits: Wait[] = []
  const rests: Rest[] = []
  let is_drafted = false
  const stop = (action: string) => (action === 'repair' && !is_drafted ? pile : action)
  const wait = (action: string, from_ms: number, until_ms: number) => {
    const is_rested = woken_ms > from_ms && woken_ms < until_ms
    if (is_rested) rests.push({ ...said, run: last_run, step: action, from_ms, until_ms: woken_ms })
    waits.push({ ...said, action: stop(action), from_ms: is_rested ? woken_ms : from_ms, until_ms })
  }
  let from_ms = row.found_ms
  for (const stay of stays) {
    if (stay.from_ms > from_ms) wait(stay.action, from_ms, stay.from_ms)
    from_ms = Math.max(from_ms, stay.until_ms)
    is_drafted ||= stay.action === 'repair'
  }
  if (run && row.is_over && (row.outcome === 'landed' || stays.at(-1)?.action === 'publish')) waits.push({ ...said, action: 'publish', from_ms, until_ms: row.settled_ms ?? from_ms })
  if (!row.is_over && !is_taken) wait(place(step), Math.min(from_ms, now), Infinity)
  if (!row.is_over && is_taken && woken_ms > now) rests.push({ ...said, run: last_run, step: place(step), from_ms: now, until_ms: woken_ms })
  if (row.is_over && row.rests_until_ms) rests.push({ ...said, run: last_run, step: 'prove', from_ms: row.settled_ms ?? from_ms, until_ms: Infinity })
  return { waits, rests }
}

const by_start = (a: Stay, b: Stay) => a.from_ms - b.from_ms

export function log_of(facts: Facts, now: number): Log {
  const live = new Set(facts.yard.active)
  const going = new Set(facts.going.map(({ id }) => id))
  const shares = shares_of(facts.every)
  const every = facts.every.flatMap((run) => stays_of(run, going.has(run.id), shares))
  const by_run = new Map<number, Stay[]>()
  for (const stay of every) by_run.set(stay.run.id, [...(by_run.get(stay.run.id) ?? []), stay])
  const by_row = new Map<number, Stay[]>()
  for (const stay of every) if (stay.run.row !== null) by_row.set(stay.run.row, [...(by_row.get(stay.run.row) ?? []), stay])
  const leads = leads_of(facts)
  const rows = new Map(facts.yard.rows.map((row) => [row.run, row]))
  const asleep = new Set(facts.yard.rows.filter((row) => leads.has(row.run ?? 0) && (facts.rests.get(row.id) ?? 0) > now).map(({ run }) => run))
  const each_row = facts.yard.rows.map((row) => {
    const lead = row.is_over ? undefined : leads.get(row.run ?? 0)
    const own = (by_row.get(row.id) ?? []).sort(by_start)
    const shared = lead ? (by_run.get(lead.id) ?? []).sort(by_start) : []
    const drafted = shared.findIndex(({ action }) => action === 'repair')
    const is_taken = live.has(lead?.id ?? row.run ?? 0)
    return waits_of(row, drafted < 0 ? own : [...own, ...shared.slice(drafted)], is_taken, ((lead && rows.get(lead.id)) ?? row).step ?? '', is_taken && !asleep.has(row.run) ? 0 : facts.rests.get(row.id) ?? 0, now)
  })
  const landed = facts.yard.rows.filter(({ outcome }) => outcome === 'landed').map(({ settled_ms }) => settled_ms ?? 0)
  const once = new Map<string, Stay>()
  const copies = new Map<string, number>()
  for (const stay of every) {
    const key = stay.until_ms === Infinity ? `${stay.run.id}` : `${stay.action} ${stay.from_ms} ${stay.until_ms}`
    copies.set(key, (copies.get(key) ?? 0) + 1)
    const held = (stay.run.with ?? []).filter((id) => stay.until_ms !== Infinity || !asleep.has(id))
    once.set(key, { ...stay, bugs: Math.max(copies.get(key)!, once.get(key)?.bugs ?? 0, 1 + held.length) })
  }
  return { waits: each_row.flatMap(({ waits }) => waits), rests: each_row.flatMap(({ rests }) => rests), stays: [...once.values()], landed }
}

export const landed_in = ({ landed }: Log, from: number, to: number) => landed.filter((ms) => ms > from && ms <= to).length

export const rests_at = ({ rests }: Log, at: number) => rests.filter(covers(at)).sort((a, b) => wakes_ms(a) - wakes_ms(b))
export const wakes_ms = ({ row, until_ms }: Rest) => (until_ms === Infinity ? row.rests_until_ms! : until_ms)

export function stops_at({ waits, stays }: Pick<Log, 'waits' | 'stays'>, at: number): Stop[] {
  const [waiting, working] = [waits.filter(covers(at)).sort((a, b) => a.from_ms - b.from_ms), stays.filter(covers(at)).sort((a, b) => b.from_ms - a.from_ms)]
  return stops.map((action) => {
    const [own, busy] = [waiting.filter((each) => each.action === action), working.filter((each) => each.action === action)]
    return { action, waiting: own, working: busy.map(({ run }) => run), bugs: busy.reduce((sum, { bugs = 1 }) => sum + bugs, own.length) }
  })
}

export type Jam = { action: string; waiting: number; is_backed: boolean }

export function jam_of(stops: Stop[], busy: number, places: number): Jam {
  const queues = stops.filter(({ action }) => action !== pile).map(({ action, waiting }) => {
    const piled = action === 'repair' ? stops.find((stop) => stop.action === pile)!.waiting.length : 0
    return { action: piled > waiting.length ? pile : action, waiting: waiting.length + piled }
  })
  const most = queues.reduce((one, two) => (two.waiting > one.waiting ? two : one))
  return { ...most, is_backed: busy > 0 && most.waiting > Math.max(busy, places) }
}

export type Box = { id: number; file: string; waits: Wait[]; tag?: Tag | undefined }
export const box_most = 3

const box_of = (file: string, waits: Wait[]): Box => ({ id: Math.min(...waits.map(({ row }) => row.id)), file, waits })

const stacked = (waits: Wait[]) => Array.from({ length: Math.ceil(waits.length / box_most) }, (_, k) => waits.slice(k * box_most, (k + 1) * box_most))

export function boxes_of(waits: Wait[], known: Yard['piles'], tags: Map<number, Tag>): Box[] {
  const by_id = new Map(waits.map((wait) => [wait.row.id, wait]))
  const boxes = (known?.piles ?? []).flatMap(({ bugs }): Box[] => {
    const own = bugs.flatMap((id) => by_id.get(id) ?? [])
    for (const { row } of own) by_id.delete(row.id)
    return stacked(own).map((part) => ({ ...box_of(part[0]!.file, part), tag: tags.get(part[0]!.row.id) ?? alone }))
  })
  const files = new Map<string, Wait[]>()
  for (const wait of by_id.values()) {
    if (wait.row.harm === 'critical') boxes.push({ ...box_of(wait.file, [wait]), tag: alone })
    else files.set(wait.file, [...(files.get(wait.file) ?? []), wait])
  }
  for (const [file, own] of files) boxes.push(...stacked(own).map((part) => box_of(file, part)))
  return boxes.sort((a, b) => b.waits.length - a.waits.length || a.waits[0]!.from_ms - b.waits[0]!.from_ms)
}
