import type { Bug, Facts, Rated } from './facts'
import { answered, gap, tries } from './facts'
import type { Rule } from './invariants'
import { looked } from './invariants'
import type { Run } from './store'

export const severities = ['critical', 'high', 'medium', 'low', 'unrated'] as const
export type Severity = (typeof severities)[number]
export type Claim = { id: number; severity: Severity; title: string; file: string; found_ms: number; until_ms: number }
export type Day = { name: string; from: number; to: number }

const days_shown = 7
const rank = (severity: Severity) => severities.indexOf(severity)
export const severity_of = (text: string | undefined): Severity => severities.find((each) => each === text) ?? 'unrated'
export const is_open = (bug: Bug) => bug.kind === 'open' || bug.kind === 'ready'

export const days_of = (now: number): Day[] =>
  Array.from({ length: days_shown }, (_, k) => {
    const [from, to] = [new Date(now), new Date(now)]
    from.setHours(0, 0, 0, 0)
    from.setDate(from.getDate() + k + 1 - days_shown)
    to.setTime(from.getTime())
    to.setDate(to.getDate() + 1)
    return { name: from.toLocaleDateString('en-GB', { day: 'numeric', month: 'short' }), from: from.getTime(), to: Math.min(now, to.getTime()) }
  })

const proof_ms = (run: Run) => Math.min(Infinity, ...tries(run).filter((s) => s.action === 'prove' && s.result === 'reproduced').map((s) => s.started_ms + (s.ms ?? 0)))
export const proved_ms = (bug: Bug) => Math.min(...bug.runs.map(proof_ms), bug.last_ms)
const is_open_at = (bug: Bug, at: number) => bug.kind !== 'quiet' && proved_ms(bug) <= at && !(bug.kind === 'fixed' && bug.fixed_ms <= at)

export function claims_of({ yard, runs }: Facts): Claim[] {
  const rows = new Map(yard.rows.map((row) => [row.id, row]))
  const first = (id: number): number => (rows.get(id)?.of ? first(rows.get(id)!.of!) : id)
  const proved = new Map<number, number>()
  for (const run of runs) if (run.row) proved.set(first(run.row), Math.min(proof_ms(run), proved.get(first(run.row)) ?? Infinity))
  const claims = new Map<number, Claim>()
  for (const row of yard.rows) {
    if (row.after) continue
    const old = claims.get(first(row.id))
    const until_ms = Math.max(old?.until_ms ?? 0, row.is_over ? row.settled_ms ?? row.found_ms : Infinity)
    const is_better = !old || (!row.is_over && rank(severity_of(row.harm)) <= rank(old.severity))
    const said = is_better ? { id: row.id, severity: severity_of(row.harm), title: row.title ?? '', file: row.file ?? '' } : old
    claims.set(first(row.id), { ...said, found_ms: Math.min(old?.found_ms ?? Infinity, row.found_ms), until_ms })
  }
  return [...claims].map(([id, claim]) => ({ ...claim, until_ms: Math.min(claim.until_ms, proved.get(id) ?? Infinity) }))
}

const is_claimed_at = (claim: Claim, at: number) => claim.found_ms <= at && at < claim.until_ms

export function bugs_by(facts: Facts, now: number) {
  const all = claims_of(facts)
  const claims = all.filter((claim) => is_claimed_at(claim, now)).sort((a, b) => rank(a.severity) - rank(b.severity) || b.found_ms - a.found_ms)
  const open = facts.bugs.filter(is_open).sort((a, b) => rank(severity_of(a.severity)) - rank(severity_of(b.severity)) || a.first_ms - b.first_ms)
  const days = days_of(now).map((day) => ({
    ...day,
    open: facts.bugs.filter((bug) => is_open_at(bug, day.to)),
    claimed: all.filter((claim) => is_claimed_at(claim, day.to)).length,
    proved: facts.bugs.filter((bug) => bug.kind !== 'quiet' && proved_ms(bug) > day.from && proved_ms(bug) <= day.to).length,
    fixed: facts.bugs.filter((bug) => bug.kind === 'fixed' && bug.fixed_ms > day.from && bug.fixed_ms <= day.to).length,
  }))
  const oldest_ms = Math.min(now, ...open.map(proved_ms))
  const fixed = facts.bugs.filter((bug) => bug.kind === 'fixed').length
  const again = facts.bugs.filter((bug) => bug.runs.some((run) => run.end.said === gap)).length
  return { open, claims, days, oldest_ms, fixed, again }
}

type Reading = 'checked' | 'changed' | 'bare'

function reads_of(facts: Facts): Map<string, number[]> {
  const reads = new Map<string, number[]>()
  for (const run of facts.runs) if (answered(run)) reads.set(run.file, [...(reads.get(run.file) ?? []), run.started_ms])
  return reads
}

function reading_at({ edited }: Rated, reads: number[], at: number): Reading {
  const edit = Math.max(0, ...edited.filter((ms) => ms <= at))
  const read = Math.max(0, ...reads.filter((ms) => ms <= at))
  return !read ? 'bare' : read >= edit ? 'checked' : 'changed'
}

export function reading_by(facts: Facts, now: number) {
  const reads = reads_of(facts)
  return days_of(now).map((day) => {
    const files = facts.files.filter((file) => !file.edited.length || file.edited[0]! <= day.to)
    const all = files.reduce((sum, file) => sum + file.lines, 0)
    const share = (kind: Reading) => (100 * files.reduce((sum, file) => sum + (reading_at(file, reads.get(file.path) ?? [], day.to) === kind ? file.lines : 0), 0)) / Math.max(1, all)
    return { ...day, checked: share('checked'), changed: share('changed'), bare: share('bare') }
  })
}

export function files_by(facts: Facts, now: number) {
  const reads = reads_of(facts)
  const { open, claims } = bugs_by(facts, now)
  const claimed = new Set(claims.map((claim) => claim.file))
  const worst = new Map<string, Severity>()
  for (const bug of open) if (!worst.has(bug.file)) worst.set(bug.file, severity_of(bug.severity))
  return facts.files.map((file) => ({ file, state: worst.get(file.path) ?? (claimed.has(file.path) ? 'claimed' : reading_at(file, reads.get(file.path) ?? [], now)) }))
}

export function rules_by(rules: Rule[], facts: Facts, now: number) {
  const ended = (run: number | null) => facts.yard.runs.get(run ?? 0)?.finished_ms ?? Infinity
  const is_fixed_at = (bug: Bug, at: number) => bug.kind === 'fixed' && bug.fixed_ms <= at
  const state_at = (rule: Rule, at: number) => {
    if (at === now) return rule.kind
    if (rule.flaws.some(({ known }) => known && is_open_at(known, at))) return 'open'
    if (rule.flaws.some(({ known }) => known && is_fixed_at(known, at))) return 'fixed'
    return rule.kind === 'checked' && rule.looks.some((look) => looked(look) && ended(look.run) <= at) ? 'checked' : 'bare'
  }
  const kept = rules.filter((rule) => rule.kind !== 'quiet' && rule.behaviour?.id !== 0)
  return days_of(now).map((day) => {
    const states = kept.filter((rule) => rule.added_ms <= day.to).map((rule) => state_at(rule, day.to))
    const [broken, fixed, held] = (['open', 'fixed', 'checked'] as const).map((kind) => states.filter((each) => each === kind).length) as [number, number, number]
    return { ...day, all: states.length, broken, fixed, held, bare: states.length - broken - fixed - held }
  })
}
