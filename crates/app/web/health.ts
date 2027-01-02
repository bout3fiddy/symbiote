import type { Bug, Facts, Rated } from './facts'
import { action_of, answered, date, disagree, gap, has_landed, is_first, leads_of, order, shares_of, since, step_names, tries, wrote } from './facts'
import type { Rule } from './invariants'
import { looked } from './invariants'
import type { BugRow, Run } from './store'

export const severities = ['critical', 'high', 'medium', 'low', 'unrated'] as const
export type Severity = (typeof severities)[number]
export const severity_names: Record<Severity, string> = { critical: 'Critical', high: 'High', medium: 'Medium', low: 'Low', unrated: 'Not rated' }
export type Claim = { id: number; severity: Severity; title: string; file: string; found_ms: number; until_ms: number; row: BugRow | undefined }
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
    return { name: date(from.getTime()), from: from.getTime(), to: Math.min(now, to.getTime()) }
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
    claims.set(first(row.id), { ...said, found_ms: Math.min(old?.found_ms ?? Infinity, row.found_ms), until_ms, row: row.is_over ? old?.row : row })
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

export type Stand = { step: string; since_ms: number; is_now: boolean; until_ms?: number }
export type Open = Stand & { id: number; title: string; file: string; severity: Severity; first_ms: number; run: number; is_proven: boolean; rule?: number | undefined }
export const given_up = 'stopped'
export const resting = 'resting'
export const piles = [given_up, resting, ...order]
export const pile_names: Record<string, string> = { [given_up]: 'Given up', [resting]: 'Resting', ...step_names }

function stand_of({ yard, rests }: Facts, leads: Map<number, Run>, row: BugRow | undefined, last: Run | undefined, still: string, first_ms: number, now: number): Stand {
  const lead = leads.get(row?.run ?? last?.id ?? 0)
  const run = lead ?? yard.runs.get(row?.run ?? 0) ?? last
  const until_ms = rests.get(row?.id ?? 0) ?? 0
  const is_put_off = lead && until_ms > now
  if (run && yard.active.includes(run.id) && !is_put_off) return { step: action_of(run), since_ms: since(run), is_now: true }
  const step = run?.steps.at(-1)
  const own = lead ? yard.rows.find((each) => each.run === lead.id) ?? row : row
  return { step: until_ms > now ? resting : own?.step ?? still, ...(until_ms > now ? { until_ms } : {}), since_ms: Math.max(run?.finished_ms ?? 0, step ? step.started_ms + (step.ms ?? 0) : first_ms), is_now: false }
}

export function stands_of(facts: Facts, { open, claims }: Pick<ReturnType<typeof bugs_by>, 'open' | 'claims'>, now: number): Open[] {
  const leads = leads_of(facts)
  const still = (bug: Bug) => (bug.kind === 'ready' ? 'publish' : bug.word === disagree ? 'judge' : bug.rests_until_ms ? resting : given_up)
  const proven = open.map((bug) => ({ id: bug.id, title: bug.title, file: bug.file, severity: severity_of(bug.severity), first_ms: proved_ms(bug), run: bug.runs.at(-1)!.id, is_proven: true, rule: bug.row?.rule, until_ms: bug.rests_until_ms, ...stand_of(facts, leads, bug.row, bug.runs.at(-1), still(bug), bug.first_ms, now) }))
  const rest = claims.map((claim) => ({ id: claim.id, title: claim.title, file: claim.file, severity: claim.severity, first_ms: claim.found_ms, run: claim.row?.run ?? 0, is_proven: false, rule: claim.row?.rule, ...stand_of(facts, leads, claim.row, undefined, 'prove', claim.found_ms, now) }))
  return [...proven, ...rest]
}

const fixing = new Set(['judge', 'repair', 'verify', 'review', 'publish'])
const is_decided = (run: Run) => run.finished_ms !== null && !['lost', 'paused', 'ready'].includes(run.end.kind)

export function repairs_by({ every }: Facts, now: number) {
  const steps = every.flatMap(tries)
  const shares = shares_of(every)
  const ended = every.filter(is_decided)
  const between = (from: number, to: number) => {
    const own = ended.filter((run) => run.finished_ms! > from && run.finished_ms! <= to)
    const repairs = own.filter((run) => tries(run).some((step) => wrote(step) && is_first(shares, step)))
    const merged = own.filter(has_landed).length
    const paid = steps.filter((step) => step.started_ms > from && step.started_ms <= to)
    const cents = (is_fixing: boolean) => (100 * paid.reduce((sum, step) => sum + (fixing.has(step.action) === is_fixing ? step.usd : 0), 0)) / Math.max(1, merged)
    return { merged, fixing: merged ? cents(true) : 0, finding: merged ? cents(false) : 0, share: repairs.length ? (100 * repairs.filter((run) => run.merged).length) / repairs.length : null }
  }
  return { days: days_of(now).map(({ name, from, to }) => ({ name, ...between(from, to) })), last: between(now - 86_400_000, now) }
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
