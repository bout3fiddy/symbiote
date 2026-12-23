import { base, order } from './facts'
import type { Run, Step } from './store'

export type Proof = { claim?: Claim; failure?: string; probe?: string }
export type Claim = { title?: string; claim?: string; evidence?: string; probe?: string }
export type Edit = { before?: string; after?: string; invariant?: string; files?: Edit[]; additional?: Edit[] }
export type Told = {
  run: { run: { base: { head: string }; target: string }; changed?: string[]; covered?: string; stages: { action: string; meter?: { summary?: string; checks?: { phase: string; code: number }[] } }[] }
  proof: { proof?: Proof; candidate?: { edit?: Edit; proof?: Proof } } | null
}
export type Line = { n: number | null; text: string; tone: string }

const rows_max = 160

export const proof_of = (told: Told) => ({ proof: told.proof?.candidate?.proof ?? told.proof?.proof ?? {}, edit: told.proof?.candidate?.edit ?? null })

export function doing(run: Run): string {
  const last = run.steps.at(-1)
  if (last?.ms !== null && last?.ms !== undefined) return 'Getting the next step ready'
  return {
    baseline: 'Checking that the tests pass first', hunt: 'Reading the file for a bug', prove: 'Writing a test that shows the bug', judge: 'Asking a second model if the bug is real',
    repair: 'Writing a fix', verify: 'Testing the fix', review: 'Having the fix reviewed', publish: 'Merging the fix',
  }[last?.action ?? 'hunt'] ?? 'Working'
}

export function short(text: string, most = 220): string {
  const plain = text.replace(/\s*\((?:[^()]*\.\w+:\d[^()]*)\)/g, '').replace(/\s+/g, ' ').trim()
  let kept = ''
  for (const each of plain.split(/(?<=[.!?])\s+(?=[A-Z`])/)) {
    if (kept && kept.length + each.length > most) break
    kept = kept ? `${kept} ${each}` : each
  }
  return kept.length > most + 80 ? `${kept.slice(0, most).replace(/\s\S*$/, '')}…` : kept
}

type Tone = 'breach' | 'sealed' | 'core' | 'hull-dim'

export function event(run: Run, step: Step, k: number, told: Told | null): { title: string; body: string; tone: Tone } {
  const stage = told?.run.stages[k]
  const said = short(stage?.meter?.summary ?? '')
  const tests = (stage?.meter?.checks ?? []).filter((c) => c.phase === 'probe')
  const failed = tests.filter((c) => c.code !== 0).length
  const extra = told ? proof_of(told) : null
  const found: Record<string, [string, string, Tone]> = {
    'baseline passed': ['The project’s tests passed before starting', '', 'hull-dim'],
    'baseline failed': ['The project’s own tests were already failing', said, 'breach'],
    'hunt found': [`Suspected a bug: ${run.title ?? 'no name given'}`, short(run.story ?? ''), 'breach'],
    'hunt no_finding': [`Read ${base(run.file)} and found nothing wrong`, short(told?.run.covered ?? ''), 'sealed'],
    'prove reproduced': [tests.length ? `A new test failed ${failed} out of ${tests.length} times, which proves the bug` : 'A new test failed, which proves the bug', '', 'breach'],
    'prove did_not_fail': ['The new test passed, so the bug was not proved', '', 'hull-dim'],
    'prove invalid_probe': ['The new test did not run properly', '', 'hull-dim'],
    'judge approved': ['A second model agreed that the bug is real', said, 'breach'],
    'judge rejected': ['A second model said this is not a bug', said, 'hull-dim'],
    'judge duplicate': ['The same bug was already known', said, 'hull-dim'],
    'repair proposed': ['Wrote a fix', short(extra?.edit?.invariant ?? ''), 'sealed'],
    'repair no_valid_edit': ['Could not write a fix that fits the code', said, 'breach'],
    'verify passed': ['The fix works and every other test still passes', '', 'sealed'],
    'verify checks_failed': ['The fix broke another test', said, 'breach'],
    'review approved': ['A reviewer accepted the fix', said, 'sealed'],
    'review rejected': ['A reviewer turned the fix down', said, 'breach'],
    'publish completed': ['Sent the fix to be merged', '', 'sealed'],
  }
  const known = found[`${step.action} ${step.result}`]
  if (known) return { title: known[0], body: known[1], tone: known[2] }
  if (step.ms === null) return { title: doing(run), body: '', tone: 'core' }
  const name = { baseline: 'Testing the project', hunt: 'Reading the file', prove: 'Proving the bug', judge: 'Checking the bug', repair: 'Writing the fix', verify: 'Testing the fix', review: 'Reviewing the fix', publish: 'Merging the fix' }[step.action] ?? 'This step'
  const why = { expected_json: 'The model’s reply could not be read.', incomplete_inference: 'The model’s reply was cut off.', provider_budget_paused: 'The budget for models had run out.', http_429: 'The model service asked for a pause.' }[step.reason ?? '']
  return { title: `${name} did not finish`, body: why ?? '', tone: 'hull-dim' }
}

export type Cite = { file: string; line: number; end: number }

export function cites_of(target: string, claim: Claim): Cite[] {
  const words = `${claim.evidence ?? ''} ${claim.claim ?? ''}`
  const found: Cite[] = []
  let file = target
  for (const m of words.matchAll(/((?:[\w-]+\/)+[\w.-]+\.\w+)(?::(\d+)(?:[-–](\d+))?)?|(?:^|[\s,(])(?:lines? |:)(\d{1,5})(?:[-–](\d{1,5}))?/g)) {
    if (m[1]) file = m[1]
    const line = Number(m[2] ?? m[4])
    if (line > 0) found.push({ file, line, end: Math.max(line, Number(m[3] ?? m[5]) || line) })
  }
  return found
}

export function place(text: string, cites: Cite[]): Line[] {
  const lines = text.split('\n')
  const marked = new Set<number>()
  const shown = new Set<number>()
  for (const c of cites) {
    const end = Math.min(c.end, c.line + 12)
    for (let n = c.line; n <= end; n += 1) marked.add(n)
    for (let n = c.line - 3; n <= end + 3; n += 1) shown.add(n)
  }
  const rows: Line[] = []
  let last = 0
  for (const n of [...shown].filter((each) => each > 0 && each <= lines.length).sort((a, b) => a - b)) {
    if (rows.length >= rows_max) break
    if (last && n > last + 1) rows.push({ n: null, text: '', tone: 'gap' })
    rows.push({ n, text: lines[n - 1]!, tone: marked.has(n) ? 'mark' : '' })
    last = n
  }
  return rows
}

export function test_lines(probe: string): Line[] {
  const lines = probe.trimEnd().split('\n')
  const start = lines.length > rows_max ? Math.max(0, lines.findIndex((each) => /^\s*(test|it|describe)\(/.test(each))) : 0
  return lines.slice(start, start + rows_max).map((text, k) => ({ n: start + k + 1, text, tone: /\b(expect|assert\w*)\b/.test(text) ? 'mark' : '' }))
}

function diff(before: string[], after: string[], from: number): Line[] {
  if (before.length * after.length > 250_000) return after.map((text, k) => ({ n: from + k, text, tone: 'add' }))
  const same = Array.from({ length: before.length + 1 }, () => new Uint16Array(after.length + 1))
  for (let a = before.length - 1; a >= 0; a -= 1) {
    for (let b = after.length - 1; b >= 0; b -= 1) same[a]![b] = before[a] === after[b] ? same[a + 1]![b + 1]! + 1 : Math.max(same[a + 1]![b]!, same[a]![b + 1]!)
  }
  const rows: Line[] = []
  let [a, b] = [0, 0]
  while (a < before.length || b < after.length) {
    if (a < before.length && b < after.length && before[a] === after[b]) {
      rows.push({ n: from + b, text: after[b]!, tone: '' })
      a += 1
      b += 1
    } else if (a < before.length && (b >= after.length || same[a + 1]![b]! >= same[a]![b + 1]!)) {
      rows.push({ n: null, text: before[a]!, tone: 'cut' })
      a += 1
    } else {
      rows.push({ n: from + b, text: after[b]!, tone: 'add' })
      b += 1
    }
  }
  return rows
}

export function fix_lines(edit: Edit, texts: Map<string, string>): Line[] {
  const pieces = [edit, ...(edit.files ?? []), ...(edit.additional ?? [])].filter((e) => e.after || e.before)
  const rows: Line[] = []
  let shown = ''
  for (const piece of pieces) {
    const before = piece.before ?? ''
    const file = [...texts].find(([, text]) => before && text.includes(before))?.[0] ?? ''
    const text = texts.get(file) ?? ''
    const from = file ? text.slice(0, text.indexOf(before)).split('\n').length : 1
    const all = diff(before ? before.split('\n') : [], (piece.after ?? '').split('\n'), from)
    const near = new Set(all.flatMap((r, k) => (r.tone ? [-3, -2, -1, 0, 1, 2, 3].map((d) => k + d) : [])))
    if (file !== shown || rows.length === 0) rows.push({ n: null, text: file || 'New code', tone: 'file' })
    shown = file
    let last = -1
    all.forEach((row, k) => {
      if (!near.has(k)) return
      if (last >= 0 && k > last + 1) rows.push({ n: null, text: '', tone: 'gap' })
      rows.push(row)
      last = k
    })
  }
  return rows.slice(0, rows_max)
}

export const reached = (run: Run) => Math.max(0, ...run.steps.map((s) => order.indexOf(s.action)))
