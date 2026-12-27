import type { Bug, Facts } from './facts'
import { ago, base, disagree, limits, many, money, stage_of } from './facts'
import { reason_of } from './invariants'
import { root_of } from './links'
import type { Invariant } from './store'
import { doing as step_doing } from './story'
import { short } from './text'

const day = 86_400_000

export type Point = { tone: 'bug' | 'good' | 'plain'; title: string; quote: string; act: string; href: string; bugs: Bug[]; sides: [string, string][] }

const last_seen = (facts: Facts) => Math.max(0, ...facts.every.map((r) => r.finished_ms ?? r.started_ms))
const stopped = (facts: Facts) => facts.every.length > 0 && facts.yard.unread.length === 0 && !facts.yard.running && facts.going.length + facts.learning.length === 0

function sides_of({ bugs, wrong }: Invariant): [string, string][] {
  const why = reason_of({ flaws: bugs, wrong })
  const both = why.match(/^(The rule) says (“.+?”), (.+?) says (“.+?”)\./s)
  if (both) return [[`${both[1]} says`, both[2]!], [`${both[3]} says`, both[4]!]]
  return why ? [['Why it may be wrong', short(why, 260)]] : bugs.slice(0, 1).map((bug) => ['What breaks it', bug.words])
}

export function points_of(facts: Facts): Point[] {
  const { yard, bugs } = facts
  const root = root_of(yard.project)
  const none = { quote: '', bugs: [], sides: [] }
  const out: Point[] = []
  for (const rule of yard.disputes) out.push({ ...none, tone: 'bug', title: rule.bugs.some((bug) => bug.outcome === 'disputed') ? disagree : 'Rule in doubt', quote: rule.words, act: 'How to answer', href: `${root}/invariant/${rule.id}`, sides: sides_of(rule) })
  for (const bug of bugs) if (bug.word === disagree && !yard.disputes.some((rule) => rule.bugs.some((each) => bug.runs.some((run) => run.id === each.run)))) out.push({ ...none, tone: 'bug', title: disagree, quote: bug.title, act: 'How to answer', href: `${root}/bug/${bug.id}` })
  const waiting = yard.automatic ? [] : bugs.filter((b) => b.kind === 'ready')
  if (waiting.length) out.push({ ...none, tone: 'good', title: `${many(waiting.length, 'fix waits', 'fixes wait')} for approval`, act: 'Fixes ready', href: `${root}/bugs/ready`, bugs: waiting })
  const purse = limits(yard)
  if (purse.is_used_up) out.push({ ...none, tone: 'plain', title: 'Daily allowance used up', quote: `${money(purse.spent)} of ${money(purse.cap)}`, act: 'Spending', href: `${root}/performance` })
  return out
}

export function doing(facts: Facts, now: number): { kind: 'open' | 'working' | 'quiet'; word: string; note: string } {
  const { going, learning, every, files, areas, yard } = facts
  if (yard.unread.length) return { kind: 'open', word: 'Cannot be read', note: `Its ${yard.unread.join(' and ')}, right now` }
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
