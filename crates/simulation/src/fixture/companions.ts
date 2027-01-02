import { facts_of, wake_of } from './facts'
import { bugs_by, stands_of } from './health'
import { jam_of, log_of, rests_at, stops_at } from './queue'

const now = 1_800_000_000_000
const hour = 3_600_000
const run = (id: number, row: number, action: string, more = {}) => ({
  id, row, file: 'sum.ts', home: 'sum.ts', lens: '', started_ms: now - hour, finished_ms: now - 1, end: { kind: 'ready', said: '', bug: ['ready', 'Ready'] },
  merged: false, with: [], title: `bug ${row}`, severity: 'high', story: null, test: null, hunt_usd: 0, noted: false, earlier: [],
  steps: [{ action, started_ms: now - hour, ms: 1, result: 'pending', reason: null, model: null, usd: 0, tokens: 0 }], ...more,
})
const row = (id: number, step: string, rests_until_ms?: number) => ({ id, run: 10 + id, step, is_over: false, found_ms: now - 2 * hour, title: `bug ${id}`, file: 'sum.ts', harm: 'high', rests_until_ms })

function seen(own: number | undefined, lead: number | undefined, active: number[]) {
  const finished = active.length ? { finished_ms: null } : {}
  const runs = [run(11, 1, 'publish', { with: [12], ...finished }), run(12, 2, 'prove')]
  const facts = facts_of({ project: 'project', unread: [], disputes: [], code: null, map: null, active, runs: new Map(runs.map((each) => [each.id, each])), rows: [row(1, 'publish', lead), row(2, 'prove', own)] } as never)
  const log = log_of(facts, now)
  const at = (ms: number) => {
    const stops = stops_at(log, ms)
    const ids = (list: { row: { id: number } }[]) => list.map(({ row }) => row.id).sort()
    return { waiting: ids(stops.flatMap(({ waiting }) => waiting)), resting: ids(rests_at(log, ms)), held: stops.find(({ working }) => working.length)?.bugs ?? 0, is_backed: jam_of(stops, 1, 1).is_backed }
  }
  const stands = stands_of(facts, bugs_by(facts, now), now).map(({ step, is_now }) => `${step}${is_now ? ' now' : ''}`)
  return { now: at(now), later: at(now + 3 * hour), stands: [...new Set(stands)].sort(), wakes: wake_of(facts, now) - now }
}

const own = now + 2 * hour
console.log(JSON.stringify({ busy: seen(own, undefined, [11]), ready: seen(own, undefined, []), parked: seen(undefined, now + hour, []), both: seen(own, now + hour, []), awake: seen(undefined, undefined, []) }))
