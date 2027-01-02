import { facts_of } from './facts'
import { jam_of, log_of, rests_at, stops_at } from './queue'

const { sheet, now } = await Bun.stdin.json()
const facts = facts_of({ ...sheet, runs: new Map(sheet.runs.map((run: { id: number }) => [run.id, run])) })
const log = log_of(facts, now)
const at = (ms: number) => {
  const stops = stops_at(log, ms)
  return { waiting: stops.flatMap(({ waiting }) => waiting.map(({ row }) => row.id)), resting: rests_at(log, ms).map(({ row }) => row.id), is_backed: jam_of(stops, 1, 1).is_backed }
}
console.log(JSON.stringify([at(now), at(now + 3 * 3_600_000)]))
