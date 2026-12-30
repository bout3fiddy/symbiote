import { base, order } from './facts'
import type { Bit } from './colours'
import { coloured, heated, later } from './colours'
import type { Run, Step } from './store'
import type { Block } from './text'
import { blocks_of, short, told as prose } from './text'

export type Proof = { claim?: Claim; failure?: string; probe?: string }
export type Claim = { title?: string; claim?: string; evidence?: string; probe?: string }
export type Edit = { path?: string; before?: string; after?: string; invariant?: string; edits?: Edit[]; files?: Edit[]; additional?: Edit[] }
export type Told = {
  run: { run: { base: { head: string }; target: string }; changed?: string[]; covered?: string; stages: { action: string; meter?: { summary?: string; checks?: { phase: string; code: number }[] } }[] }
  proof: { proof?: Proof; candidate?: { edit?: Edit; proof?: Proof } } | null
}
export type Line = { n: number | null; text: string; tone: string; bits?: Bit[] }

const rows_max = 240

export const proof_of = (told: Told) => ({ proof: told.proof?.candidate?.proof ?? told.proof?.proof ?? {}, edit: told.proof?.candidate?.edit ?? null })

export function doing(run: Run): string {
  const last = run.steps.at(-1)
  if (last?.ms !== null && last?.ms !== undefined) return 'Getting the next step ready'
  return {
    simulate: 'Running the project’s simulator', read: `Reading ${base(run.file)}`, derive: 'Working out rules', find: 'Finding the files this is about',
    baseline: 'Checking that no fixed bug is back', hunt: 'Reading the file for a bug', prove: 'Writing a test that shows the bug', judge: 'Asking a second model if the bug is real',
    repair: 'Writing a fix', verify: 'Testing the fix', review: 'Having the fix reviewed', publish: 'Merging the fix',
  }[last?.action ?? 'hunt'] ?? 'Working'
}

function reasons(said: string): Block[] {
  const each = said.split(' | ')
  return each.length < 2 ? prose(said, 420) : each.slice(0, 4).flatMap((one) => prose(one, 220).map((block): Block => ({ ...block, kind: 'item' })))
}

type Tone = 'bug' | 'good' | 'work' | 'dim'

export function event(run: Run, step: Step, k: number, told: Told | null): { title: string; body: Block[]; tone: Tone } {
  const stage = told?.run.stages[k]
  const said = stage?.meter?.summary ?? ''
  const tests = (stage?.meter?.checks ?? []).filter((c) => c.phase === 'probe')
  const failed = tests.filter((c) => c.code !== 0).length
  const extra = told ? proof_of(told) : null
  const known_as = run.title ?? said
  const title = known_as ? `: ${known_as}` : ''
  const found: Record<string, [string, string, Tone]> = {
    'simulate passed': ['The project’s simulator ran without a failure', '', 'dim'],
    'simulate found': ['The project’s simulator noticed a failure', '', 'dim'],
    'simulate skipped': ['The project’s simulator could not run', '', 'dim'],
    'read written': [`Read ${base(run.file)} and wrote down what it promises`, said, 'dim'],
    'read no_finding': [`Read ${base(run.file)} and found no promise in it`, said, 'dim'],
    'derive written': ['Worked out what must always hold', said, 'dim'],
    'derive no_finding': ['Found nothing here that must always hold', said, 'dim'],
    'find written': ['Found the files this is about', said, 'dim'],
    'find no_finding': ['Found no file this could be about', said, 'dim'],
    'baseline passed': ['No bug that was fixed before is back', '', 'dim'],
    'baseline duplicate': ['A bug that was fixed before is back, and its new fix is on the way', '', 'dim'],
    'baseline recurrence': [`A bug that was fixed before is back${title}`, run.story ?? '', 'bug'],
    'find located': ['Found the file this is about', '', 'dim'],
    'hunt found': [`Suspected a bug${title}`, run.story ?? '', 'bug'],
    'hunt existing_test': [`One of the project’s own tests shows a bug${title}`, run.story ?? '', 'bug'],
    'hunt duplicate': ['Found only a bug that was known already', '', 'dim'],
    'hunt no_finding': [`Read ${base(run.file)} and found nothing wrong`, told?.run.covered ?? '', 'good'],
    'prove reproduced': [tests.length ? `A new test failed ${failed} out of ${tests.length} times, which proves the bug` : 'A new test failed, which proves the bug', '', 'bug'],
    'prove did_not_fail': ['The new test passed, so the bug was not proved', '', 'dim'],
    'prove invalid_probe': ['The new test did not run properly', '', 'dim'],
    'prove inconsistent': ['The new test failed only some of the time', '', 'dim'],
    'judge approved': ['A second model agreed that the bug is real', said, 'bug'],
    'judge rejected': ['A second model said this is not a bug', said, 'dim'],
    'judge duplicate': ['The same bug was already known', said, 'dim'],
    'judge wrong_invariant': ['The invariant itself is wrong, so this is not a bug', said, 'dim'],
    'judge invalid_probe': ['A second model said the test proves nothing', said, 'dim'],
    'repair proposed': ['Wrote a fix', extra?.edit?.invariant ?? '', 'good'],
    'repair no_valid_edit': ['Could not write a fix that fits the code', said, 'bug'],
    'verify passed': ['The fix works and every other test still passes', said, 'good'],
    'verify checks_failed': ['The fix broke another test', said, 'bug'],
    'verify probe_failed': ['The bug is still there with the fix', said, 'bug'],
    'review approved': ['A reviewer accepted the fix', said, 'good'],
    'review rejected': ['A reviewer turned the fix down', said, 'bug'],
    'review wrong_invariant': ['The invariant itself is wrong, so this is not a bug', said, 'dim'],
    'review invalid_probe': ['A reviewer said the test proves nothing', said, 'dim'],
    'publish completed': ['Sent the fix to be merged', '', 'good'],
  }
  const known = found[`${step.action} ${step.result}`]
  if (step.action === 'publish' && step.result === 'completed' && said) return { title: 'The project’s own checks turned the fix down', body: prose(said), tone: 'bug' }
  if (known && step.action === 'review' && step.result === 'rejected') return { title: known[0], body: reasons(said), tone: known[2] }
  if (step.result === 'sources_disagree') return { title: 'Two sources of the project disagree, so a person has to say which is right', body: said.split(' | ').flatMap(blocks_of), tone: 'bug' }
  if (known) return { title: known[0], body: prose(known[1]), tone: known[2] }
  if (step.ms === null) return { title: doing(run), body: [], tone: 'work' }
  const name = { simulate: 'The simulator', read: 'Reading', derive: 'Working out invariants', find: 'Finding the files', baseline: 'Looking for old bugs', hunt: 'Reading the file', prove: 'Proving the bug', judge: 'Checking the bug', repair: 'Writing the fix', verify: 'Testing the fix', review: 'Reviewing the fix', publish: 'Merging the fix' }[step.action] ?? 'This step'
  const why = { expected_json: 'The model’s reply could not be read.', incomplete_inference: 'The model’s reply was cut off.', provider_budget_paused: 'The budget for models had run out.', http_429: 'The model service asked for a pause.', no_known_price: 'The price of an earlier request never became known, so this run may not ask any more.' }[step.reason ?? '']
  return { title: `${name} did not finish`, body: prose(why ?? said), tone: 'dim' }
}

export type Cite = { file: string; line: number; end: number; why?: string }

const why_most = 260

export type Note = { path?: string; before?: string; after?: string; why?: string; now?: string }
const note_key = ({ path, before, after }: Note) => JSON.stringify([path ?? '', before ?? '', after ?? ''])
const brief_paths = (text: string) => text.replace(/(?:[\w-]+\/)+([\w.-]+\.\w+)/g, '$1')

function why_of(sentence: string): string {
  const bare = sentence.trim().replace(/^(?:[\w-]+\/)+[\w.-]+\.\w+(?::\d+(?:[-–]\d+)?)?:?\s+/, '')
  const named = /^(?:[a-z]+s|then|only|never) /.test(bare) && bare !== sentence.trim() ? `This ${bare}` : bare
  const said = short(brief_paths(named).replace(/;$/, ''), why_most)
  return /^[a-z]+[ ,]/.test(said) ? said.slice(0, 1).toUpperCase() + said.slice(1) : said
}

export const is_test = (file: string) => /(?:^|[/._-])(?:tests?|spec)(?:[/._-]|$)/.test(file)

export function cites_of(target: string, claim: Claim): Cite[] {
  const evidence = claim.evidence ?? ''
  const words = `${evidence} ${claim.claim ?? ''}`
  const starts = [0, ...[...evidence.matchAll(/[.;!?]\s+(?=[A-Z`]|[\w-]+\/)/g)].map((m) => m.index + m[0].length)]
  const told = new Set<number>()
  const found: Cite[] = []
  const seen = [target, ...[...words.matchAll(/(?:[\w-]+\/)+[\w.-]+\.\w+/g)].map(([path]) => path)]
  let file = target
  for (const m of words.matchAll(/((?:[\w-]+\/)*[\w.-]+\.(?:tsx?|jsx?|mjs|cjs|json|css|html|md|py|rs|go|zig|sh|sql|toml|ya?ml|swift|java|kt|rb|c|h|cc|cpp|hpp|cs|php)\b)(?::(\d+)(?:[-–](\d+))?)?|(?:^|[\s,(])(?:lines? |:)(\d{1,5})(?:[-–](\d{1,5}))?/g)) {
    if (m[1]) file = m[1].includes('/') ? m[1] : seen.find((path) => base(path) === m[1]) ?? ''
    const line = file ? Number(m[2] ?? m[4]) : 0
    if (!(line > 0)) continue
    const nr = m.index < evidence.length ? starts.findLastIndex((at) => at <= m.index) : -1
    const why = nr >= 0 && !told.has(nr) && !is_test(file) ? why_of(evidence.slice(starts[nr], starts[nr + 1])) : ''
    if (why) told.add(nr)
    found.push({ file, line, end: Math.max(line, Number(m[3] ?? m[5]) || line), ...(why ? { why } : {}) })
  }
  return found
}

function level(rows: Line[]): Line[] {
  const text = (row: Line) => (row.bits ?? []).map((bit) => bit.text).join('')
  const deep = Math.min(...rows.map(text).filter((each) => each.trim()).map((each) => each.length - each.trimStart().length))
  if (!Number.isFinite(deep) || deep === 0) return rows
  return rows.map((row) => (row.bits ? { ...row, bits: later(row.bits, deep) } : row))
}

export function place(text: string, cites: Cite[], path: string, most = 12): Line[] {
  const lines = coloured(text, path)
  const marked = new Set<number>()
  const shown = new Set<number>()
  const whys = new Map<number, string[]>()
  for (const c of cites) {
    const end = Math.min(c.end, c.line + most)
    if (c.why) whys.set(c.line, [...(whys.get(c.line) ?? []), c.why])
    for (let n = c.line; n <= end; n += 1) marked.add(n)
    for (let n = c.line - 3; n <= end + 3; n += 1) shown.add(n)
  }
  const parts: Line[][] = []
  let last = 0
  let count = 0
  for (const n of [...shown].filter((each) => each > 0 && each <= lines.length).sort((a, b) => a - b)) {
    if (count >= rows_max) break
    if (n > last + 1 || !parts.length) parts.push([])
    const rows = parts.at(-1)!
    for (const text of whys.get(n) ?? []) rows.push({ n: null, text, tone: 'wrong' })
    rows.push({ n, text: '', bits: lines[n - 1]!, tone: marked.has(n) && lines[n - 1]!.some((bit) => bit.text.trim()) ? 'mark' : '' })
    last = n
    count += 1
  }
  const is_told = (rows: Line[]) => rows.some(({ tone }) => tone === 'wrong')
  const rows = parts.sort((a, b) => Number(is_told(b)) - Number(is_told(a))).flatMap((each, k): Line[] => (k ? [{ n: null, text: '', tone: 'gap' }, ...each] : each))
  return level(rows)
}

export function test_lines(probe: string, failure: string, path: string): { lines: Line[]; found: boolean } {
  const plain = probe.trimEnd().split('\n')
  const bits = coloured(plain.join('\n'), path)
  const matcher = failure.match(/expect\([^)]*\)((?:\.\w+)*\.\w+)\(/)?.[1] ?? ''
  const own = Math.max(0, plain.findIndex((each) => /\b(test|it)\(/.test(each) && failure.length > 0 && each.includes(failure.split(': ')[0]!)))
  const asks = plain.flatMap((each, k) => (/\b(expect|assert\w*)\b/.test(each) && !/^\s*import\b/.test(each) ? [k] : []))
  const hits = matcher ? plain.flatMap((each, k) => (k >= own && each.includes(`${matcher}(`) ? [k] : [])) : []
  const found = hits.length === 1
  const marks = found ? hits : asks
  const start = plain.length > rows_max ? Math.max(0, plain.findIndex((each) => /^\s*(test|it|describe)\(/.test(each))) : 0
  const lines = bits.slice(start, start + rows_max).map((row, k): Line => ({ n: start + k + 1, text: '', bits: row, tone: marks.includes(start + k) ? 'mark' : '' }))
  return { lines, found }
}

export function verdict(failure: string): Line[] {
  const said = failure.split(/\s\|\s|\n/).map((each) => each.trim()).filter((each) => /^(Expected|Received)\b/.test(each))
  return said.map((text) => ({ n: null, text, tone: text.startsWith('Expected') ? 'good' : 'mark' }))
}

type Row = { n: number | null; tone: '' | 'cut' | 'add'; at: number }

function diff(before: string[], after: string[], from: number): Row[] {
  if (before.length * after.length > 250_000) return after.map((_, at) => ({ n: from + at, tone: 'add', at }))
  const same = Array.from({ length: before.length + 1 }, () => new Uint16Array(after.length + 1))
  for (let a = before.length - 1; a >= 0; a -= 1) {
    for (let b = after.length - 1; b >= 0; b -= 1) same[a]![b] = before[a] === after[b] ? same[a + 1]![b + 1]! + 1 : Math.max(same[a + 1]![b]!, same[a]![b + 1]!)
  }
  const rows: Row[] = []
  let [a, b] = [0, 0]
  while (a < before.length || b < after.length) {
    if (a < before.length && b < after.length && before[a] === after[b]) {
      rows.push({ n: from + b, tone: '', at: b })
      a += 1
      b += 1
    } else if (a < before.length && (b >= after.length || same[a + 1]![b]! >= same[a]![b + 1]!)) {
      rows.push({ n: null, tone: 'cut', at: a })
      a += 1
    } else {
      rows.push({ n: from + b, tone: 'add', at: b })
      b += 1
    }
  }
  return rows
}

function changed(one: string, two: string): [number, number, number, number] | null {
  const pieces = (text: string) => text.match(/\w+|\s+|[^\w\s]/g) ?? []
  const [a, b] = [pieces(one), pieces(two)]
  let [head, tail] = [0, 0]
  while (head < Math.min(a.length, b.length) && a[head] === b[head]) head += 1
  while (tail < Math.min(a.length, b.length) - head && a[a.length - 1 - tail] === b[b.length - 1 - tail]) tail += 1
  const start = a.slice(0, head).join('').length
  const end = a.slice(a.length - tail).join('').length
  const kept = a.slice(0, head).concat(a.slice(a.length - tail)).join('').trim().length
  const from = (text: string) => Math.max(start, text.length - text.trimStart().length)
  const range: [number, number, number, number] = [from(one), one.length - end, from(two), two.length - end]
  const near = kept * 5 >= Math.max(one.trim().length, two.trim().length) * 2
  return near && (range[1] > range[0] || range[3] > range[2]) ? range : null
}

function piece_lines(before: string, after: string, was: string, now: string, at: number, path: string): Line[] {
  const start = was.slice(0, at).split('\n').length
  const [old, neu] = [before ? before.split('\n') : [], after ? after.split('\n') : []]
  const [a, b] = [coloured(was, path), coloured(now, path)]
  const rows = diff(old, neu, start)
  const lines = rows.map((row): Line => ({ n: row.n, text: '', tone: row.tone, bits: (row.tone === 'cut' ? a : b)[start - 1 + row.at] ?? [] }))
  for (let k = 0; k < rows.length; k += 1) {
    if (rows[k]!.tone !== 'cut') continue
    let cuts = 0
    while (rows[k + cuts]?.tone === 'cut') cuts += 1
    for (let n = 0; n < cuts && rows[k + cuts + n]?.tone === 'add'; n += 1) {
      const range = changed(old[rows[k + n]!.at]!, neu[rows[k + cuts + n]!.at]!)
      if (!range) continue
      lines[k + n]!.bits = heated(lines[k + n]!.bits!, range[0], range[1])
      lines[k + cuts + n]!.bits = heated(lines[k + cuts + n]!.bits!, range[2], range[3])
    }
    k += cuts - 1
  }
  return lines
}

export const pieces_of = (edit: Edit) => [edit, ...(edit.edits ?? []), ...(edit.files ?? []), ...(edit.additional ?? [])].filter((e) => e.after || e.before)

export function fix_lines(edit: Edit, sources: Map<string, string>, notes: Note[] = []): Line[] {
  const by_place = new Map(notes.map((note) => [note_key(note), note]))
  const said = new Set<string>()
  const saying = (text: string | undefined, tone: string): Line[] => {
    if (!text || said.has(text)) return []
    said.add(text)
    const bare = brief_paths(text).replace(/^approv(?:al|ed|e)[:.,]\s+/i, '')
    return [{ n: null, text: /^[a-z]+ /.test(bare) ? bare.slice(0, 1).toUpperCase() + bare.slice(1) : bare, tone }]
  }
  const texts = new Map(sources)
  const placed = pieces_of(edit).map((piece) => ({ before: piece.before ?? '', after: piece.after ?? '', file: piece.path ?? [...sources].find(([, text]) => piece.before && text.includes(piece.before))?.[0] ?? '' }))
  const rows: Line[] = []
  for (const file of [...new Set(placed.map((each) => each.file))].sort((a, b) => Number(is_test(a)) - Number(is_test(b)))) {
    rows.push({ n: null, text: file || 'New code', tone: 'file' })
    placed.filter((each) => each.file === file).forEach(({ before, after }, turn) => {
      const known = texts.get(file) ?? ''
      const whole = before !== '' && known.includes(before)
      const [was, at] = whole ? [known, known.indexOf(before)] : [before, 0]
      const now = was.slice(0, at) + after + was.slice(at + before.length)
      if (whole) texts.set(file, now)
      const all = level(piece_lines(before, after, was, now, at, file))
      if (!whole && known) for (const row of all) row.n = null
      const near = new Set(all.flatMap((r, k) => (r.tone ? [-3, -2, -1, 0, 1, 2, 3].map((d) => k + d) : [])))
      const note = is_test(file) ? undefined : by_place.get(note_key({ path: file, before, after }))
      const [first, added] = [all.findIndex((row) => row.tone), all.findIndex((row) => row.tone === 'add')]
      let last = turn > 0 ? -2 : -1
      all.forEach((row, k) => {
        if (!near.has(k)) return
        if (last !== -1 && k > last + 1) rows.push({ n: null, text: '', tone: 'gap' })
        if (k === first) rows.push(...saying(note?.why, 'wrong'))
        if (k === (added < 0 ? first : added)) rows.push(...saying(note?.now, 'agreed'))
        rows.push(row)
        last = k
      })
    })
  }
  return rows.length > rows_max ? [...rows.slice(0, rows_max), { n: null, text: '', tone: 'gap' }] : rows
}

export const reached = (run: Run) => Math.max(0, ...run.steps.map((s) => order.indexOf(s.action)))
