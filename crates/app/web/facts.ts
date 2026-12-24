import type { Atlas, Code, File, Run, Step, Yard } from './store'

export type BugKind = 'open' | 'ready' | 'fixed' | 'quiet'
export type Bug = { id: number; title: string; file: string; kind: BugKind; word: string; story: string; severity: string; runs: Run[]; first_ms: number; last_ms: number; fixed_ms: number; gone: boolean }
export type Rated = File & { area: string; open: number; fixed: number; checks: number; checked_ms: number; risk: number; why: string; state: string }

export type Near = { path: string; uses: boolean; used: boolean; edits: number; traced: number; pull: number }
export type Use = { from: string; to: string; count: number }
export type Station = { name: string; words: string[]; lines: number; files: number; open: number; checked: number; lines_checked: number }

const day = 86_400_000
const proving = new Set(['ready', 'landed', 'merged', 'declined', 'stale', 'rejected', 'regression', 'no_repair'])
const deciding = new Set([...proving, 'refuted', 'duplicate', 'unproven'])
const open_words: Record<string, string> = { regression: 'Fix broke a test', rejected: 'Fix turned down', stale: 'Fix outdated', no_repair: 'No fix yet' }

export const base = (file: string) => file.slice(file.lastIndexOf('/') + 1)
export const many = (n: number, one: string, more = `${one}s`) => `${n.toLocaleString('en-GB')} ${n === 1 ? one : more}`
export const money = (usd: number) => `$${usd < 10 ? usd.toFixed(2) : Math.round(usd).toLocaleString('en-GB')}`

export function span(ms: number): string {
  if (ms < 60_000) return `${Math.max(1, Math.round(ms / 1000))} s`
  if (ms < 3_600_000) return `${Math.round(ms / 60_000)} min`
  if (ms < 2 * day) return `${Math.round(ms / 3_600_000)} h`
  return `${Math.round(ms / day)} days`
}

export const clock = (ms: number) => `${Math.floor(Math.max(0, ms) / 60_000)}:${String(Math.floor(Math.max(0, ms) / 1000) % 60).padStart(2, '0')}`
export const time = (ms: number) => new Date(ms).toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit' })
export const date = (ms: number) => new Date(ms).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' })
export const ago = (ms: number, now: number) => (ms ? `${span(Math.max(0, now - ms))} ago` : 'never')

const wins = new Set(['found', 'no_finding', 'reproduced', 'approved', 'proposed', 'passed', 'completed', 'reconciled'])
export const won = (step: Step) => wins.has(step.result)
const useless = new Set(['error', 'interrupted', 'invalid_probe', 'no_valid_edit', 'failed', 'pending'])
export const useful = (step: Step) => !useless.has(step.result)
export const tries = (run: Run) => [...run.earlier, ...run.steps]
export const spent = (run: Run) => tries(run).reduce((sum, s) => sum + s.usd, 0)
export const answered = (run: Run) => run.steps.some((s) => ['found', 'no_finding', 'reproduced', 'did_not_fail'].includes(s.result))
export const order = ['hunt', 'prove', 'judge', 'repair', 'verify', 'review', 'publish']
export const step_names: Record<string, string> = { hunt: 'Read', prove: 'Prove', judge: 'Check', repair: 'Fix', verify: 'Test', review: 'Review', publish: 'Merge', baseline: 'Tests before' }

export const stage_means: Record<string, string> = { hunt: 'Look for a bug', prove: 'Write a failing test', judge: 'Ask a second model', repair: 'Write the change', verify: 'Run every test', review: 'Review the fix', publish: 'Add it to the project' }
export const action_of = (run: Run) => (order.includes(run.steps.at(-1)?.action ?? '') ? run.steps.at(-1)!.action : 'hunt')
export const stage_of = (run: Run) => step_names[action_of(run)]!
export const since = (run: Run) => run.steps.at(-1)?.started_ms ?? run.started_ms

export function track(run: Run, going: boolean): string[] {
  const reached = Math.max(-1, ...run.steps.map((s) => order.indexOf(s.action)))
  const last = order.indexOf(action_of(run))
  return order.map((action, k) => {
    if (going && k === last) return 'now'
    const end = run.steps.findLast((s) => s.action === action)
    if (!end) return k < reached ? 'done' : going && k === 0 && reached < 0 ? 'now' : 'wait'
    if (end.ms === null) return going ? 'now' : 'fail'
    return won(end) && !(action === 'publish' && run.outcome === 'rejected') ? 'done' : 'fail'
  })
}

export function bugs_of(runs: Iterable<Run>): Bug[] {
  const groups = new Map<string, Run[]>()
  for (const run of [...runs].sort((a, b) => a.id - b.id)) {
    if (!run.title || run.outcome === 'no_finding') continue
    const key = `${run.file}\n${run.title}`
    groups.set(key, [...(groups.get(key) ?? []), run])
  }
  return [...groups.values()].map((group) => {
    const landed = group.find((r) => r.outcome === 'landed' || r.outcome === 'merged')
    const last = group.findLast((r) => deciding.has(r.outcome ?? ''))?.outcome ?? ''
    const proved = group.some((r) => proving.has(r.outcome ?? '') || r.steps.some((s) => s.action === 'prove' && s.result === 'reproduced'))
    const said = group.findLast((r) => r.story) ?? group.at(-1)!
    const [kind, word]: [BugKind, string] = landed
      ? ['fixed', 'Fixed']
      : last === 'refuted' ? ['quiet', 'Not a bug']
      : last === 'duplicate' ? ['quiet', 'Known already']
      : last === 'declined' ? ['quiet', 'Declined']
      : !proved ? ['quiet', 'Not proved']
      : last === 'ready' ? ['ready', 'Fix ready']
      : ['open', open_words[last] ?? 'Open']
    return {
      id: group[0]!.id, title: group[0]!.title!, file: said.home, kind, word, story: said.story ?? '', severity: said.severity ?? '', runs: group,
      first_ms: group[0]!.started_ms, last_ms: Math.max(...group.map((r) => r.finished_ms ?? r.started_ms)), fixed_ms: landed?.finished_ms ?? 0, gone: false,
    }
  })
}

function past(bugs: Bug[], runs: Run[]): Bug[] {
  const landed = new Map<string, number>()
  for (const run of runs) if (run.outcome === 'landed') for (const file of [run.home, run.file]) landed.set(file, Math.max(landed.get(file) ?? 0, run.finished_ms ?? 0))
  return bugs.map((bug) => {
    const newest = bug.runs.at(-1)!.steps.at(-1)?.result
    const later = Math.max(landed.get(bug.file) ?? 0, landed.get(bug.runs[0]!.file) ?? 0)
    const gone = bug.kind === 'open' && (newest === 'did_not_fail' || later > bug.last_ms)
    return gone ? { ...bug, gone, word: 'May be fixed' } : bug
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
      state: working.has(file.path) ? 'working' : bad ? 'open' : good ? 'fixed' : seen ? 'checked' : 'bare',
    }
  })
}

const garbled = new Set(['expected_json', 'repeated_page', 'incomplete'])

export function ending(run: Run, going: boolean): string {
  switch (run.outcome) {
    case 'no_finding': return 'Nothing found'
    case 'ready': return 'Fix ready'
    case 'landed': case 'merged': return 'Bug fixed'
    case 'declined': return 'Fix declined'
    case 'refuted': case 'unproven': case 'duplicate': return 'False alarm'
    case 'no_repair': case 'regression': case 'rejected': case 'stale': return 'Fix failed'
    case 'baseline_failed': return 'Tests already failing'
  }
  if (going) return 'Running'
  const bad = run.steps.findLast((s) => s.result === 'error' || s.result === 'interrupted') ?? run.steps.at(-1)
  const reason = bad?.reason ?? ''
  if (reason === 'incomplete_inference') return 'Reply cut off'
  if (reason === 'provider_budget_paused' || reason === 'http_429') return 'Out of budget'
  if (garbled.has(reason) || reason.startsWith('invalid_')) return 'Unusable reply'
  return 'Stopped early'
}

export type Facts = { yard: Yard; runs: Run[]; bugs: Bug[]; files: Rated[]; areas: string[]; by_path: Map<string, Rated>; going: Run[]; near: Map<string, Near[]>; stations: Station[]; uses: Use[] }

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

export function facts_of(yard: Yard): Facts {
  const runs = [...yard.runs.values()].sort((a, b) => a.id - b.id)
  const bugs = past(bugs_of(runs), runs)
  const files = yard.code ? rate(yard.code, yard.map, runs, bugs, yard.active) : []
  const sizes = new Map<string, number>()
  for (const f of files) sizes.set(f.area, (sizes.get(f.area) ?? 0) + f.lines)
  const falling = [...sizes].sort((a, b) => a[1] - b[1]).map(([name]) => name)
  const areas = [...falling.filter((_, k) => k % 2 === 0), ...falling.filter((_, k) => k % 2 === 1).reverse()]
  const going = runs.filter((r) => yard.active.includes(r.id))
  const stations = [...falling].reverse().map((name) => {
    const own = files.filter((f) => f.area === name)
    return { name, words: yard.map?.areas.find((a) => a.name === name)?.words ?? [], lines: sizes.get(name) ?? 0, files: own.length, open: own.reduce((sum, f) => sum + f.open, 0), checked: own.filter((f) => f.checks > 0).length, lines_checked: own.reduce((sum, f) => sum + (f.checks > 0 ? f.lines : 0), 0) }
  })
  return { yard, runs, bugs, files, areas, by_path: new Map(files.map((f) => [f.path, f])), going, stations, ...links_of(yard.map, files) }
}

export function limits(yard: Yard): { spent: number; cap: number; left: number; machines: number; machines_max: number } {
  const parts = Object.values(yard.budget ?? {}).filter((v): v is Record<string, unknown> => typeof v === 'object' && v !== null)
  const purse = parts.find((p) => 'daily_limit_usd' in p)
  const today = purse?.today_utc as Record<string, number> | undefined
  const yardarm = parts.find((p) => 'concurrency_max' in p)
  return {
    spent: Number(today?.estimated_usd ?? 0), cap: Number(purse?.daily_limit_usd ?? 0), left: Number(purse?.estimated_left_usd ?? 0),
    machines: Number(yardarm?.running_sandboxes ?? 0), machines_max: Number(yardarm?.concurrency_max ?? 0),
  }
}
