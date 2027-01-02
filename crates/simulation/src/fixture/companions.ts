import { bug_at, facts_of, leads_of, wake_of } from './facts'
import { bugs_by, given_up, stands_of } from './health'
import { jam_of, log_of, rests_at, stops_at } from './queue'
import { groups_of, held_of } from './ties'

type Cell = { value: unknown; deps: unknown[] }
type Seen = [working: number, waiting: number, resting: number]
let cells: Cell[] = []
let turn = 0
let made = 0
const useMemo = (make: () => unknown, deps: unknown[]) => {
  const at = turn++
  const old = cells[at]
  if (!old || deps.some((each, k) => !Object.is(each, old.deps[k]))) cells[at] = { value: (made++, make()), deps }
  return cells[at]!.value
}
Bun.plugin({ name: 'hooks', setup: (build) => void build.module('preact/hooks', () => ({ exports: { useMemo }, loader: 'object' })) })
Object.assign(globalThis, { location: { hash: '' } })
const { use_woken } = await import('./woken')

const now = 1_800_000_000_000
const hour = 3_600_000
const run = (id: number, row: number, action: string, more = {}) => ({
  id, row, file: 'sum.ts', home: 'sum.ts', lens: '', started_ms: now - hour, finished_ms: now - 1, end: { kind: 'ready', said: '', bug: ['ready', 'Ready'] },
  merged: false, with: [], title: `bug ${row}`, severity: 'high', story: null, test: null, hunt_usd: 0, noted: false, earlier: [{ action: 'prove', started_ms: now - 2 * hour, ms: 1, result: 'reproduced', reason: null, model: null, usd: 0, tokens: 0 }],
  steps: [{ action, started_ms: now - hour, ms: 1, result: 'pending', reason: null, model: null, usd: 0, tokens: 0 }], ...more,
})
const row = (id: number, step: string, rests_until_ms?: number) => ({ id, run: 10 + id, step, is_over: false, found_ms: now - 2 * hour, title: `bug ${id}`, file: 'sum.ts', harm: 'high', rests_until_ms })
const sum = (counts: number[]) => counts.reduce((all, each) => all + each, 0)
const tally = (said: { is_now: boolean; rests: boolean }[]): Seen => [said.filter(({ is_now }) => is_now).length, said.filter(({ is_now, rests }) => !is_now && !rests).length, said.filter(({ rests }) => rests).length]

function views(facts: ReturnType<typeof facts_of>, ms: number) {
  turn = 0
  const log = use_woken(facts, ms, () => log_of(facts, ms))
  const groups = use_woken(facts, ms, () => groups_of(facts, new Map(), ms))
  const stands = use_woken(facts, ms, () => stands_of(facts, bugs_by(facts, ms), ms))
  const stops = stops_at(log, ms)
  const waiting = sum(stops.map((stop) => stop.waiting.length))
  const chunks = groups.flatMap((group) => group.chunks)
  const in_chunks = (is_going: boolean) => sum(chunks.filter((chunk) => chunk.is_going === is_going).map(({ bugs }) => bugs.length))
  const loose = (is_resting: boolean) => sum(groups.filter(({ key }) => (key === 'resting') === is_resting).map((group) => group.loose.length))
  const leads = leads_of(facts)
  const cases = facts.yard.rows.filter(({ is_over }) => !is_over).map(({ run }) => {
    const bug = bug_at(facts.bugs, run!)!
    return { row: bug.row!.id, ...held_of(facts, bug.row, leads.get(run!) ?? bug.runs.at(-1)!, ms) }
  })
  const pipeline: Seen = [sum(stops.map(({ bugs }) => bugs)) - waiting, waiting, rests_at(log, ms).length]
  const home: Seen = [in_chunks(true), in_chunks(false) + loose(false), loose(true)]
  const bugs = tally(stands.filter(({ step }) => step !== given_up).map(({ step, is_now }) => ({ is_now, rests: step === 'resting' })))
  return { all: [pipeline, home, bugs, tally(cases.map(({ is_going, rests }) => ({ is_now: is_going, rests })))], chunks: cases.map(({ chunk }) => chunk.length), opened: cases.map(({ row, rests }) => [row, rests]) }
}

function seen(own: number | undefined, lead: number | undefined, active: number[], more: unknown[] = [], same = {}) {
  const finished = active.length ? { finished_ms: null } : {}
  const ahead = 'title' in same ? { ...same, with: [] } : { with: [12], ...finished }
  const over = run(13, 3, 'prove', { end: { kind: 'failed', said: '', bug: ['open', 'No fix yet'] } })
  over.steps[0]!.result = 'reproduced'
  const runs = [run(11, 1, 'publish', ahead), run(12, 2, 'prove', same), ...(more.length ? [over] : [])]
  const facts = facts_of({ project: 'project', unread: [], disputes: [], code: null, map: null, active, runs: new Map(runs.map((each) => [each.id, each])), rows: [{ ...row(1, 'publish', lead), ...same }, { ...row(2, 'prove', own), ...same }, ...more] } as never)
  const log = log_of(facts, now)
  const at = (ms: number) => {
    const stops = stops_at(log, ms)
    const ids = (list: { row: { id: number } }[]) => list.map(({ row }) => row.id).sort()
    return { waiting: ids(stops.flatMap(({ waiting }) => waiting)), resting: ids(rests_at(log, ms)), held: stops.find(({ working }) => working.length)?.bugs ?? 0, is_backed: jam_of(stops, 1, 1).is_backed }
  }
  const stands = stands_of(facts, bugs_by(facts, now), now).map(({ step, is_now }) => `${step}${is_now ? ' now' : ''}`)
  const wakes = wake_of(facts, now)
  cells = []
  made = 0
  const times = wakes < Infinity ? [now, wakes - 1, wakes] : [now]
  const shown = times.map((ms) => ({ ...views(facts, ms), made }))
  return { now: at(now), later: at(now + 3 * hour), stands: [...new Set(stands)].sort(), wakes: wakes - now, shown }
}

const own = now + 2 * hour
const over = { id: 3, is_over: true, outcome: 'no_repair', found_ms: now - 2 * hour, settled_ms: now - 1, harm: 'high', rests_until_ms: now + hour }
console.log(JSON.stringify({
  busy: seen(own, undefined, [11]), ready: seen(own, undefined, []), parked: seen(undefined, now + hour, []), both: seen(own, now + hour, []), awake: seen(undefined, undefined, []),
  stale: seen(undefined, now + hour, [11]), over: seen(undefined, undefined, [11], [over]), mixed: seen(own, undefined, [11], [over]),
  twins: seen(undefined, own, [], [], { title: 'one title' }),
}))
