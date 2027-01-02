import { still } from './still'
import type { Atlas, BugRow, Code, End, File, Run, Step, Yard } from './store'

export type BugKind = NonNullable<End['bug']>[0]
export type Bug = { id: number; title: string; file: string; kind: BugKind | 'bare'; word: string; story: string; severity: string; runs: Run[]; first_ms: number; last_ms: number; fixed_ms: number; row?: BugRow; rests_until_ms?: number }
export type Rated = File & { area: string; open: number; fixed: number; checks: number; checked_ms: number; risk: number; risks: [number, number, number]; why: string; state: string }

export type Near = { path: string; uses: boolean; used: boolean; edits: number; traced: number; pull: number }
export type Use = { from: string; to: string; count: number }
export type Station = { name: string; words: string[]; lines: number; files: number; open: number; checked: number; lines_checked: number }

const day = 86_400_000
export const gap = 'Fix had a gap'
export const disagree = 'Two sources disagree'

export const base = (file: string) => file.slice(file.lastIndexOf('/') + 1)
export const file_of = ({ file }: { file: string }) => (file === '.' ? 'the whole project' : base(file))
export function known_as(path: string, among: string[]): string {
  const parts = path.split('/')
  let name = parts.pop()!
  const is_vague = () => /^((mod|lib|index)\.|src\/)/.test(name) || among.some((other) => other !== path && other.endsWith(`/${name}`))
  while (parts.length > 0 && is_vague()) name = `${parts.pop()}/${name}`
  return name
}
export const many = (n: number, one: string, more = `${one}s`) => `${n.toLocaleString('en-GB')} ${n === 1 ? one : more}`
export const money = (usd: number) => `$${usd < 10 ? usd.toFixed(2) : Math.round(usd).toLocaleString('en-GB')}`

export function span(ms: number): string {
  if (ms < 60_000) return `${Math.max(1, Math.round(ms / 1000))} s`
  if (ms < 3_600_000) return `${Math.round(ms / 60_000)} min`
  if (ms < 2 * day) return `${Math.round(ms / 3_600_000)} h`
  return `${Math.round(ms / day)} days`
}

export const clock = (ms: number) => `${Math.floor(Math.max(0, ms) / 60_000)}:${String(Math.floor(Math.max(0, ms) / 1000) % 60).padStart(2, '0')}`
export const date = (ms: number) => new Date(ms).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' })
export const time = (ms: number) => new Date(ms).toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit' })
export const ago = (ms: number, now: number) => (ms ? `${span(Math.max(0, now - ms))} ago` : 'never')

const wins = new Set(['found', 'existing_test', 'no_finding', 'reproduced', 'approved', 'proposed', 'passed', 'completed', 'reconciled', 'duplicate', 'sources_disagree'])
export const won = (step: Step) => wins.has(step.result)
const useless = new Set(['error', 'interrupted', 'invalid_probe', 'no_valid_edit', 'failed', 'pending'])
export const useful = (step: Step) => !useless.has(step.result)
export const wrote = (step: Step) => step.action === 'repair' && step.result === 'proposed'
export const tries = (run: Run) => [...run.earlier, ...run.steps]
const shareable = new Set(['repair', 'verify', 'review'])
const share_of = ({ action, started_ms }: Step) => `${action} ${started_ms}`
export type Shares = Map<string, { step: Step; ms: number; is_landed: boolean }>
export const has_landed = (run: Run) => run.merged && run.steps.some(({ action }) => action === 'publish')

export function shares_of(runs: Run[]): Shares {
  const all: Shares = new Map()
  for (const run of runs) {
    const landed_from = has_landed(run) ? tries(run).findLast(wrote)?.started_ms ?? Infinity : Infinity
    for (const step of tries(run)) {
      if (!shareable.has(step.action)) continue
      const old = all.get(share_of(step))
      const is_landed = step.started_ms >= landed_from
      const keeps_old = old && (old.is_landed === is_landed ? old.step.tokens >= step.tokens : old.is_landed)
      all.set(share_of(step), { step: keeps_old ? old.step : step, ms: (old?.ms ?? 0) + (step.ms ?? 0), is_landed: is_landed || !!old?.is_landed })
    }
  }
  return all
}
export const length_of = (shares: Shares, step: Step) => (shareable.has(step.action) ? shares.get(share_of(step))!.ms : step.ms ?? 0)
export const is_first = (shares: Shares, step: Step) => !shareable.has(step.action) || shares.get(share_of(step))!.step === step
export const spent = (run: Run) => tries(run).reduce((sum, s) => sum + s.usd, 0)
export const bug_at = (bugs: Bug[], id: number) => bugs.find((bug) => bug.id === id) ?? bugs.find((bug) => bug.runs.some((run) => run.id === id))
export const cost = (bug: Bug) => bug.runs.reduce((sum, r) => sum + spent(r), bug.runs.at(-1)!.hunt_usd)
export const answered = (run: Run) => run.steps.some((s) => ['found', 'no_finding', 'reproduced', 'did_not_fail'].includes(s.result))
export const order = ['hunt', 'prove', 'judge', 'repair', 'verify', 'review', 'publish']
export const early = ['simulate', 'read', 'derive', 'find']
export const step_names: Record<string, string> = { simulate: 'Simulator', read: 'Read docs', derive: 'Invariants', find: 'Find files', hunt: 'Read', prove: 'Prove', judge: 'Check', repair: 'Repair', verify: 'Test', review: 'Review', publish: 'Merge', baseline: 'Old bugs' }

export const stage_means: Record<string, string> = { hunt: 'Look for a bug', prove: 'Write a failing test', judge: 'Ask a second model', repair: 'Write the change', verify: 'Run every test', review: 'Review the fix', publish: 'Add it to the project' }
export const stages = [{ name: 'Find', steps: ['hunt', 'prove', 'judge'] }, { name: 'Fix', steps: ['repair', 'verify', 'review', 'publish'] }]
export const action_of = (run: Run) => (order.includes(run.steps.at(-1)?.action ?? '') ? run.steps.at(-1)!.action : 'hunt')
export const stage_of = (run: Run) => step_names[action_of(run)]!
export const is_early = (run: Run) => early.includes(run.steps[0]?.action ?? '')
export function leads_of({ every, yard }: Pick<Facts, 'every' | 'yard'>): Map<number, Run> {
  const waits = new Set(yard.rows.filter(({ is_over }) => !is_over).map(({ run }) => run))
  const leads = every.filter((run) => run.finished_ms === null || (run.end.kind === 'ready' && waits.has(run.id)))
  return new Map(leads.flatMap((run) => (run.with ?? []).map((id) => [id, run] as const)))
}
export function drafts_of({ every, yard }: Facts): Map<string, { merged: number; all: number }> {
  const drafts = new Map<number, { model: string; is_merged: boolean; is_waiting: boolean }>()
  for (const run of every) {
    const fix = tries(run).findLast(wrote)
    if (!fix?.model) continue
    const old = drafts.get(fix.started_ms)
    const is_waiting = yard.active.includes(run.id) || run.finished_ms === null || ['lost', 'paused', 'ready'].includes(run.end.kind)
    drafts.set(fix.started_ms, { model: fix.model, is_merged: old?.is_merged || run.end.kind === 'fixed', is_waiting: old?.is_waiting || is_waiting })
  }
  const all = new Map<string, { merged: number; all: number }>()
  for (const { model, is_merged, is_waiting } of drafts.values()) {
    if (is_waiting && !is_merged) continue
    const own = all.get(model) ?? { merged: 0, all: 0 }
    all.set(model, { merged: own.merged + Number(is_merged), all: own.all + 1 })
  }
  return all
}
export const since = (run: Run) => run.steps.at(-1)?.started_ms ?? run.started_ms

export function track(run: Run, going: boolean): string[] {
  const reached = Math.max(-1, ...run.steps.map((s) => order.indexOf(s.action)))
  const last = order.indexOf(action_of(run))
  return order.map((action, k) => {
    if (going && k === last) return 'now'
    const end = run.steps.findLast((s) => s.action === action)
    if (!end) return k < reached ? 'done' : going && k === 0 && reached < 0 ? 'now' : 'wait'
    if (end.ms === null) return going ? 'now' : 'fail'
    return won(end) && !(action === 'publish' && run.end.kind === 'failed') ? 'done' : 'fail'
  })
}

function bugs_of(runs: Run[], yard: Yard): Bug[] {
  const rows = new Map(yard.rows.map((row) => [row.id, row]))
  const groups = new Map<string, Run[]>()
  const keys = new Map<string, string>()
  const held = new Map<string, number>()
  const known = (id: number | null): string | undefined => {
    const row = rows.get(id ?? 0)
    const fix = yard.runs.get(row?.after ?? 0)
    return keys.get(`row ${id}`) ?? (fix?.end.said === gap ? keys.get(`run ${fix.id}`) : undefined) ?? (row?.of ? known(row.of) : undefined)
  }
  for (const run of runs) {
    if (!run.title || run.end.kind === 'clean') continue
    const said = `${run.file}\n${run.title}`
    const own = rows.get(run.row ?? 0)?.is_over === false ? run.row! : 0
    const same = keys.get(said) ?? said
    const key = known(run.row) ?? (own && held.has(same) ? `row ${own}` : same)
    if (own && !held.has(key)) held.set(key, own)
    for (const name of [`run ${run.id}`, said, ...(run.row ? [`row ${run.row}`] : [])]) keys.set(name, key)
    groups.set(key, [...(groups.get(key) ?? []), run])
  }
  const waiting = yard.rows.filter((row) => !row.is_over).map((row) => [known(row.id), row] as const)
  const paths = new Set(yard.code?.files.map(({ path }) => path))
  return [...groups].map(([key, group]) => {
    const proved = group.some((r) => r.steps.some((s) => s.action === 'prove' && s.result === 'reproduced'))
    const tests = (run: Run | undefined) => group.filter((r) => r.test && r.test === run?.test).flatMap((r) => r.steps.findLast((s) => s.action === 'prove')?.result ?? []).filter((said) => ['reproduced', 'did_not_fail'].includes(said))
    const passed = (run: Run | undefined) => run?.steps.at(-1)?.result === 'did_not_fail'
    const judged = group.filter((r) => r.end.bug && !(proved && passed(r) && !tests(r).includes('reproduced')))
    const last = judged.findLast((r) => r.end.bug![1] !== 'Known already') ?? judged.at(-1)
    const row = rows.get(last?.row ?? 0)
    const answer = last?.end.bug?.[1] === disagree && row?.outcome !== 'disputed' ? row : undefined
    const passes = passed(last) && proved
    const again = waiting.some(([of, each]) => of === key && each !== row)
    const heard: [BugKind, string] = !again && passes && tests(last).at(-1) === 'did_not_fail' ? ['fixed', 'Fixed meanwhile'] : answer?.is_over ? ['quiet', 'Decided'] : (!again && !passes && !answer && last?.end.bug) || ['open', 'Open']
    const [kind, word] = heard[0] !== 'open' || proved ? heard : ['quiet', 'Not proved'] as const
    const said = group.findLast((r) => r.story) ?? group.at(-1)!
    return {
      id: group[0]!.id, title: said.title!, file: paths.size && !paths.has(said.home) ? said.file : said.home, kind, word, story: said.story ?? '', severity: said.severity ?? '', runs: group,
      first_ms: group[0]!.started_ms, last_ms: Math.max(...group.map((r) => r.finished_ms ?? r.started_ms)), fixed_ms: kind === 'fixed' ? last?.finished_ms ?? 0 : 0, row: waiting.findLast(([of]) => of === key)?.[1], rests_until_ms: row?.rests_until_ms,
    }
  })
}

function shares(values: number[]): number[] {
  const top = Math.max(1, ...values)
  return values.map((v) => Math.sqrt(v / top))
}

export function rate(code: Code, map: Atlas | null, runs: Run[], bugs: Bug[], active: number[]): Rated[] {
  const open = new Map<string, number>()
  const fixed = new Map<string, number>()
  for (const bug of bugs) {
    if (bug.kind === 'open' || bug.kind === 'ready') open.set(bug.file, (open.get(bug.file) ?? 0) + 1)
    if (bug.kind === 'fixed') fixed.set(bug.file, (fixed.get(bug.file) ?? 0) + 1)
  }
  const checks = new Map<string, [number, number]>()
  for (const run of runs) {
    if (!answered(run)) continue
    const [n, at] = checks.get(run.file) ?? [0, 0]
    checks.set(run.file, [n + 1, Math.max(at, run.finished_ms ?? run.started_ms)])
  }
  const working = new Set(runs.filter((r) => active.includes(r.id)).map((r) => r.file))
  const hard = shares(code.files.map((f) => f.hardest?.branches ?? 0))
  const often = shares(code.files.map((f) => f.month))
  return code.files.map((file, k) => {
    const bad = open.get(file.path) ?? 0
    const good = fixed.get(file.path) ?? 0
    const [seen, at] = checks.get(file.path) ?? [0, 0]
    const top = file.hardest
    const why = [
      bad ? many(bad, 'open bug') : '',
      file.month ? `${many(file.month, 'edit')} this month` : '',
      top && top.branches > 15 ? `${top.branches} paths through ${top.name || 'one function'}` : '',
    ].filter(Boolean).join(', ')
    return {
      ...file, area: map?.areas[map.of[k] ?? 0]?.name ?? 'Code', open: bad, fixed: good, checks: seen, checked_ms: at, why,
      risk: Math.round(100 * (0.4 * Math.min(1, bad / 2) + 0.3 * hard[k]! + 0.3 * often[k]!)),
      risks: [Math.min(1, bad / 2), hard[k]!, often[k]!],
      state: working.has(file.path) ? 'working' : bad ? 'open' : good ? 'fixed' : seen ? 'checked' : 'bare',
    }
  })
}

export const is_lost = ({ unread }: Yard) => unread.includes('runs') || unread.includes('invariants')
export const ending = (run: Run, going: boolean) => (going ? 'Running' : run.end.said)

export type Facts = { yard: Yard; every: Run[]; runs: Run[]; bugs: Bug[]; files: Rated[]; areas: string[]; by_path: Map<string, Rated>; going: Run[]; learning: Run[]; near: Map<string, Near[]>; stations: Station[]; uses: Use[]; rests: Map<number, number> }

function links_of(map: Atlas | null, files: Rated[]): { near: Map<string, Near[]>; uses: Use[] } {
  const near = new Map<string, Near[]>()
  const uses = new Map<string, Use>()
  for (const [a, b, imports, edits, traced] of map?.links ?? []) {
    const [from, to] = [files[a], files[b]]
    if (!from || !to) continue
    const [first, second] = [(imports & 1) > 0, (imports & 2) > 0]
    const both = { edits, traced, pull: 2 * traced + Number(imports > 0) + Math.min(3, edits / 4) }
    near.set(from.path, [...(near.get(from.path) ?? []), { path: to.path, uses: first, used: second, ...both }])
    near.set(to.path, [...(near.get(to.path) ?? []), { path: from.path, uses: second, used: first, ...both }])
    if (from.area === to.area) continue
    for (const [one, two, on] of [[from.area, to.area, first], [to.area, from.area, second]] as const) {
      if (!on) continue
      const key = `${one}\n${two}`
      uses.set(key, { from: one, to: two, count: (uses.get(key)?.count ?? 0) + 1 })
    }
  }
  for (const list of near.values()) list.sort((a, b) => b.pull - a.pull || (a.path < b.path ? -1 : 1))
  return { near, uses: [...uses.values()].sort((a, b) => b.count - a.count || (a.from + a.to < b.from + b.to ? -1 : 1)) }
}

export function why_near(n: Near): string {
  const parts = [n.traced ? `traced together ${n.traced === 1 ? 'once' : `${n.traced} times`}` : '', n.uses ? 'this file uses it' : '', n.used ? 'it uses this file' : '', n.edits ? `edited together ${n.edits === 1 ? 'once' : `${n.edits} times`}` : '']
  const said = parts.filter(Boolean).join(', ')
  return said.charAt(0).toUpperCase() + said.slice(1)
}

function rests_of({ every, yard }: Pick<Facts, 'every' | 'yard'>): Map<number, number> {
  const leads = leads_of({ every, yard })
  const by_run = new Map(yard.rows.map((row) => [row.run, row]))
  return new Map(yard.rows.flatMap((row) => {
    const lead = leads.get(row.run ?? 0)
    if (row.is_over || (!lead && yard.active.includes(row.run ?? 0))) return []
    const held_ms = lead && !yard.active.includes(lead.id) ? by_run.get(lead.id)?.rests_until_ms ?? 0 : 0
    const until_ms = Math.max(row.rests_until_ms ?? 0, held_ms)
    return until_ms ? [[row.id, until_ms] as const] : []
  }))
}

export const is_resting = ({ rests }: Pick<Facts, 'rests'>, row: BugRow | undefined, now: number) => (rests.get(row?.id ?? 0) ?? 0) > now
export const woken_of = ({ rests }: Facts, now: number) => Math.max(0, ...[...rests.values()].filter((ms) => ms <= now))
export const wake_of = ({ rests }: Facts, now: number) => Math.min(Infinity, ...[...rests.values()].filter((ms) => ms > now))

export function facts_of(yard: Yard): Facts {
  const every = [...yard.runs.values()].sort((a, b) => a.id - b.id)
  const runs = every.filter((r) => !is_early(r))
  const bugs = bugs_of(runs, yard)
  const files = yard.code ? still(yard.project, rate(yard.code, yard.map, runs, bugs, yard.active)) : []
  const sizes = new Map<string, number>()
  for (const f of files) sizes.set(f.area, (sizes.get(f.area) ?? 0) + f.lines)
  const falling = [...sizes].sort((a, b) => a[1] - b[1]).map(([name]) => name)
  const areas = [...falling.filter((_, k) => k % 2 === 0), ...falling.filter((_, k) => k % 2 === 1).reverse()]
  const [learning, going] = [every.filter(is_early), runs].map((list) => list.filter((r) => yard.active.includes(r.id))) as [Run[], Run[]]
  const stations = [...falling].reverse().map((name) => {
    const own = files.filter((f) => f.area === name)
    return { name, words: yard.map?.areas.find((a) => a.name === name)?.words ?? [], lines: sizes.get(name) ?? 0, files: own.length, open: own.reduce((sum, f) => sum + f.open, 0), checked: own.filter((f) => f.checks > 0).length, lines_checked: own.reduce((sum, f) => sum + (f.checks > 0 ? f.lines : 0), 0) }
  })
  return { yard, every, runs, bugs, files, areas, by_path: new Map(files.map((f) => [f.path, f])), going, learning, stations, rests: rests_of({ every, yard }), ...links_of(yard.map, files) }
}

export function limits(yard: Yard): { spent: number; cap: number; is_used_up: boolean; machines: number; machines_max: number } {
  const parts = Object.values(yard.budget ?? {}).filter((v): v is Record<string, unknown> => typeof v === 'object' && v !== null)
  const purse = parts.find((p) => 'daily_limit_usd' in p)
  const today = purse?.today_utc as Record<string, number> | undefined
  const yardarm = parts.find((p) => 'concurrency_max' in p)
  return {
    spent: Number(today?.estimated_usd ?? 0), cap: Number(purse?.daily_limit_usd ?? 0), is_used_up: Number(purse?.left_today_usd ?? 1) < Number(purse?.run_usd ?? 0),
    machines: Number(yardarm?.running_sandboxes ?? 0), machines_max: Number(yardarm?.concurrency_max ?? 0),
  }
}
