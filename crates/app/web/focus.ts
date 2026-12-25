import type { Bug, Facts } from './facts'
import { ago, base, disagree, limits, many, money, stage_of } from './facts'
import { reason_of } from './invariants'
import { root_of } from './links'
import type { Invariant } from './store'
import { doing as step_doing } from './story'
import { short } from './text'

const day = 86_400_000
const kinds = ['unread', 'stopped', 'disputed', 'waiting', 'money'] as const

export type Point = { kind: (typeof kinds)[number]; tone: 'bug' | 'good' | 'plain'; title: string; quote: string; note: string; act: string; href: string; bugs: Bug[]; sides: [string, string][] }

const last_seen = (facts: Facts) => Math.max(0, ...facts.every.map((r) => r.finished_ms ?? r.started_ms))
const stopped = (facts: Facts) => facts.every.length > 0 && facts.yard.unread.length === 0 && !facts.yard.running && facts.going.length + facts.learning.length === 0

function sides_of({ bugs, wrong }: Invariant): [string, string][] {
  const why = reason_of({ flaws: bugs, wrong })
  const both = why.match(/^(The rule) says (“.+?”), (.+?) says (“.+?”)\./s)
  if (both) return [[`${both[1]} says`, both[2]!], [`${both[3]} says`, both[4]!]]
  return why ? [['Why it may be wrong', short(why, 260)]] : bugs.slice(0, 1).map((bug) => ['What breaks it', bug.words])
}

export function points_of(facts: Facts, now: number): Point[] {
  const { yard, bugs } = facts
  const root = root_of(yard.project)
  const none = { quote: '', bugs: [], sides: [] }
  const out: Point[] = []
  if (yard.unread.length) out.push({ ...none, kind: 'unread', tone: 'bug', title: 'Something here cannot be read', note: `Symbiote cannot read its ${yard.unread.join(' and ')} right now, so a dispute or a fix that waits for you may be missing on this page. It tries again by itself.`, act: 'See the bugs it has read', href: `${root}/bugs` })
  if (stopped(facts)) out.push({ ...none, kind: 'stopped', tone: 'bug', title: 'Symbiote has stopped here', note: `It last did something ${ago(last_seen(facts), now)}. \`symbiote attach\` with the project’s path or URL starts it again.`, act: 'See the last run', href: `${root}/run/${facts.every.at(-1)!.id}` })
  for (const rule of yard.disputes) out.push({ ...none, kind: 'disputed', tone: 'bug', title: rule.bugs.some((bug) => bug.outcome === 'disputed') ? disagree : 'Is this rule right?', quote: rule.words, note: `Tell an agent “rule ${rule.id} is right” or “rule ${rule.id} is wrong”. Symbiote then fixes the bug, or drops the rule.`, act: 'How to answer', href: `${root}/invariant/${rule.id}`, sides: sides_of(rule) })
  for (const bug of bugs) if (bug.word === disagree && !yard.disputes.some((rule) => rule.bugs.some((each) => bug.runs.some((run) => run.id === each.run)))) out.push({ ...none, kind: 'disputed', tone: 'bug', title: disagree, quote: bug.title, note: 'Tell an agent whether this is a bug. Symbiote then fixes it, or leaves it alone.', act: 'Read the bug', href: `${root}/bug/${bug.id}` })
  const waiting = yard.automatic ? [] : bugs.filter((b) => b.kind === 'ready')
  if (waiting.length) out.push({ ...none, kind: 'waiting', tone: 'good', title: `${many(waiting.length, 'fix waits', 'fixes wait')} for your approval`, note: 'Every test passed, and this project does not merge by itself. `symbiote next` hands them out, `symbiote done` closes each.', act: 'See what is ready', href: `${root}/bugs/ready`, bugs: waiting })
  const purse = limits(yard)
  if (purse.is_used_up) out.push({ ...none, kind: 'money', tone: 'plain', title: 'Today’s allowance is used up', note: `${money(purse.spent)} of ${money(purse.cap)} spent. Symbiote goes on at 00:00 UTC${purse.cap < 72 ? ', or sooner with a higher daily limit in `~/.symbiote/budget.json`' : ''}.`, act: 'See the spending', href: `${root}/performance` })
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

export function by_need(list: { facts: Facts; points: Point[] }[]): { facts: Facts; points: Point[] }[] {
  const rank = (each: { facts: Facts; points: Point[] }) => (each.points[0] ? kinds.indexOf(each.points[0].kind) : each.facts.runs.length ? 10 : 20)
  return [...list].sort((a, b) => rank(a) - rank(b) || b.points.length - a.points.length || (a.facts.yard.project < b.facts.yard.project ? -1 : 1))
}
