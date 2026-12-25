import type { Bug, Facts } from './facts'
import { ago, base, many, money, spent, stage_of } from './facts'
import { root_of } from './links'
import type { Run } from './store'
import { doing as step_doing } from './story'

const day = 86_400_000
const stuck_max = 3

export type Point = { kind: 'stopped' | 'stuck' | 'waiting' | 'recheck' | 'money' | 'unread'; tone: 'bug' | 'good' | 'plain'; title: string; quote: string; note: string; act: string; href: string; bugs: Bug[]; files: string[] }

export const fell = (run: Run) => run.end.kind === 'failed'
export const paused = (run: Run) => run.end.kind === 'paused'
const tries = (bug: Bug) => bug.runs.filter(fell).length
const cost = (bug: Bug) => bug.runs.reduce((sum, r) => sum + spent(r), 0)
const last_seen = (facts: Facts) => Math.max(0, ...facts.every.map((r) => r.finished_ms ?? r.started_ms))
const stopped = (facts: Facts) => facts.every.length > 0 && !facts.yard.running && facts.going.length + facts.learning.length === 0

function stuck_points(facts: Facts, root: string): Point[] {
  const stuck = facts.bugs.filter((b) => b.kind === 'open' && !b.gone && tries(b) >= 2).sort((a, b) => tries(b) - tries(a) || cost(b) - cost(a))
  const out: Point[] = stuck.slice(0, stuck_max).map((b) => ({
    kind: 'stuck', tone: 'bug', title: 'Symbiote cannot fix this bug', quote: b.title, note: `${many(tries(b), 'fix', 'fixes')} written, none held. ${money(cost(b))} spent so far.`,
    act: 'Read the bug', href: `${root}/bug/${b.id}`, bugs: [b], files: [],
  }))
  const rest = stuck.slice(stuck_max)
  if (rest.length) out.push({ kind: 'recheck', tone: 'bug', title: `${many(rest.length, 'more bug')} Symbiote cannot fix`, quote: '', note: 'Two fixes or more were written for each, and none held.', act: 'See all open bugs', href: `${root}/bugs/open`, bugs: rest, files: [] })
  return out
}

export function points_of(facts: Facts, now: number): Point[] {
  const root = root_of(facts.yard.project)
  const none = { quote: '', bugs: [], files: [] }
  const out: Point[] = []
  if (stopped(facts)) out.push({ ...none, kind: 'stopped', tone: 'bug', title: 'Symbiote has stopped here', note: `It last did something ${ago(last_seen(facts), now)}. Start it again to go on checking.`, act: 'See the last run', href: `${root}/run/${facts.every.at(-1)!.id}` })
  out.push(...stuck_points(facts, root))
  const waiting = facts.bugs.filter((b) => b.kind === 'ready' && b.last_ms < now - 3_600_000)
  if (waiting.length) out.push({ ...none, kind: 'waiting', tone: 'good', title: `${many(waiting.length, 'fix', 'fixes')} not merged yet`, note: 'Every test passed over an hour ago. Someone may need to approve the change.', act: 'See what is ready', href: `${root}/bugs/ready`, bugs: waiting })
  const gone = facts.bugs.filter((b) => b.gone)
  if (gone.length) out.push({ ...none, kind: 'recheck', tone: 'good', title: `${many(gone.length, 'open bug')} may be fixed already`, note: 'The newest test passes, or a fix has landed in the same file since.', act: 'See the open bugs', href: `${root}/bugs/open`, bugs: gone })
  const recent = facts.runs.filter((r) => r.started_ms > now - day)
  const cut = recent.filter(paused)
  if (cut.length) out.push({ ...none, kind: 'money', tone: 'plain', title: `${many(cut.length, 'run')} stopped when the allowance ran out`, note: `That is ${Math.max(1, Math.round((100 * cut.length) / recent.length))}% of the last day. A higher daily limit would let them finish.`, act: 'See the spending', href: `${root}/performance` })
  const unread = facts.runs.length ? facts.files.filter((f) => f.checks === 0 && f.month > 20).sort((a, b) => b.risk - a.risk).slice(0, 3) : []
  if (unread.length) out.push({ ...none, kind: 'unread', tone: 'plain', title: `${many(unread.length, 'busy file')} nobody has checked`, note: 'They change often and are hard to follow, so new bugs are likely here.', act: 'See the code', href: `${root}/code`, files: unread.map((f) => f.path) })
  return out
}

export function doing(facts: Facts, now: number): { kind: 'open' | 'working' | 'quiet'; word: string; note: string } {
  const { going, learning, every, files, areas, yard } = facts
  if (going.length === 1) return { kind: 'working', word: 'Working', note: `${base(going[0]!.file)}, ${stage_of(going[0]!).toLowerCase()} stage` }
  if (going.length) return { kind: 'working', word: 'Working', note: `${many(going.length, 'file')} being worked on` }
  if (learning.length) return { kind: 'working', word: 'Working', note: step_doing(learning[0]!) }
  if (!every.length) return { kind: 'quiet', word: 'Not started', note: files.length ? `${many(files.length, 'file')} in ${many(areas.length, 'area')}` : 'Reading the code' }
  if (yard.paused) return { kind: 'open', word: 'Paused', note: 'Nothing new starts until it is resumed' }
  if (stopped(facts)) return { kind: 'open', word: 'Stopped', note: `Last seen ${ago(last_seen(facts), now)}` }
  const wait = Number(yard.budget?.wait_ms ?? 0)
  const rest = yard.hunts ? `No more than ${many(yard.hunts, 'hunt')} a day, the next at ${new Date((Math.floor(now / day) + 1) * day).toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit' })}` : 'The next file starts soon'
  return { kind: 'quiet', word: 'Waiting', note: wait > 0 ? `For its allowance, back in ${Math.max(1, Math.round(wait / 60_000))} min` : rest }
}

export function by_need(list: { facts: Facts; points: Point[] }[]): { facts: Facts; points: Point[] }[] {
  const order = ['stopped', 'stuck', 'waiting', 'recheck', 'money', 'unread']
  const rank = (each: { facts: Facts; points: Point[] }) => (each.points[0] ? order.indexOf(each.points[0].kind) : each.facts.runs.length ? 10 : 20)
  return [...list].sort((a, b) => rank(a) - rank(b) || b.points.length - a.points.length || (a.facts.yard.project < b.facts.yard.project ? -1 : 1))
}
