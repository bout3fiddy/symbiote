import type { Bug, Facts } from './facts'
import { base, disagree, known_as, many } from './facts'
import type { Behaviour, Invariant, Line, Look, Run, Taken } from './store'
import type { Held } from './whole'

export type Kind = 'open' | 'working' | 'bare' | 'fixed' | 'checked' | 'quiet'
export type Flaw = Invariant['bugs'][number] & { kind: Exclude<Kind, 'checked'>; known: Bug | undefined }
export type Rule = Omit<Invariant, 'bugs' | 'behaviour'> & { behaviour: Behaviour | null; kind: Kind; said: string; area: string; flaws: Flaw[]; others: Flaw[] }

export const words: Record<Kind, string> = { open: 'Broken', working: 'Being checked', bare: 'Not checked yet', fixed: 'Bug fixed', checked: 'No break found', quiet: 'No longer promised' }
export const kinds = Object.keys(words) as Kind[]
const harms = ['critical', 'high', 'medium', 'low']
const reports: Behaviour = { id: 0, kind: 'behaviour', words: 'Without a rule', source: '', quote: null, invariants: 0 }

export const looked = (look: Taken) => look.state === 'done' && !['stale', 'interrupted'].includes(look.outcome ?? '')

export const sources_of = ({ spans, behaviour }: Pick<Rule, 'spans' | 'behaviour'>): [string, string][] =>
  spans.length ? spans.map((said) => [said.source, `“${said.words}”`]) : behaviour?.id ? [[behaviour.source || 'Added by hand', behaviour.quote || !behaviour.source ? `“${behaviour.quote || behaviour.words}”` : behaviour.quote === '' ? 'Learnt from a bug fixed here' : 'Read from here']] : []

export const twins_of = ({ id, formula }: Rule, rules: Rule[]) =>
  rules.filter((r) => r.id !== id && formula && r.formula?.file === formula.file && r.formula.name === formula.name).sort((a, b) => a.id - b.id)

export function read_of(look: Look | undefined): string {
  if (look?.read != null) return `${look.read} of ${many(look.files, 'file')} read`
  return look?.outcome === 'no_finding' ? `${many(look.files, 'file')}, not known if read to the end` : ''
}
export const is_undecided = ({ kind, outcome }: Pick<Rule, 'kind' | 'outcome'>) => kind === 'bare' && outcome === 'disputed'
export const reason_of = ({ flaws, wrong }: { flaws: Pick<Flaw, 'outcome' | 'misread'>[]; wrong: string | null }) => (flaws.find((f) => f.outcome === 'disputed')?.misread ?? wrong ?? '').split(' | ')[0]!
export const bugs_at = (path: string, { flaws }: Pick<Rule, 'flaws'>) => flaws.filter((f) => f.kind === 'open' && f.known?.file === path).length

const wanted = new Map<string, string>()
const got = new Map<string, Line | null>()
export const want = (project: string, at: string) => wanted.set(project, at)
export const line_of = (project: string) => got.get(project)
export const take = (project: string, at: string, line: Line | null) => wanted.get(project) === at && got.set(project, line)

export const heading = (path: string) => base(path).replace(/\.\w+(?=$|, part )/, '').replace(/[-_]+/g, ' ').replace(/(?<=[a-z0-9])[A-Z]+/g, (cap) => ` ${cap.length > 1 ? cap : cap.toLowerCase()}`)

function flaw_of(bug: Invariant['bugs'][number], known: Bug | undefined): Flaw {
  const fixed = known ? known.kind === 'fixed' : bug.outcome === 'landed'
  const open = known && known.kind !== 'quiet' && (bug.outcome === 'landed' || !bug.is_settled)
  if (bug.outcome === 'disputed' && !fixed) return { ...bug, known: known && { ...known, kind: 'bare', word: disagree }, kind: 'bare' }
  return { ...bug, known, kind: fixed ? 'fixed' : open ? 'open' : bug.state === 'done' ? 'quiet' : 'working' }
}

export const tested_as = (flaws: Pick<Flaw, 'state'>[]) => (flaws.some(({ state }) => state === 'taken') ? 'Being tested' : 'Found, not proven yet')

function state_of(rule: Invariant, flaws: Flaw[]): [Kind, string] {
  const has = (kind: Flaw['kind']) => flaws.some((f) => f.kind === kind)
  const { files_total: all, files_seen: seen, files_begun: begun } = rule
  const more = rule.files_left ? ', looking for more' : ''
  if (has('open')) return ['open', `Broken${more}`]
  if (has('working')) return ['working', tested_as(flaws.filter((f) => f.kind === 'working'))]
  if (rule.looks.some((look) => look.state === 'taken')) return ['working', rule.looks.some(looked) ? 'Being checked again' : 'Being checked']
  if (rule.outcome === 'disputed') return ['bare', has('bare') ? disagree : 'Called wrong, a person has to decide']
  if (rule.is_dropped && has('fixed')) return ['quiet', 'Bug fixed, no longer promised']
  if (rule.is_dropped) return ['quiet', rule.wrong || rule.looks.some((look) => look.outcome === 'declined') ? 'The rule was wrong' : words.quiet]
  if (has('fixed')) return ['fixed', `Bug fixed${more}`]
  if (seen > 0 && seen < all) return ['bare', `No break in ${seen} of ${many(all, 'file')}`]
  if (begun > seen) return ['bare', 'Partly checked']
  const kind = seen > 0 ? 'checked' : 'bare'
  return [kind, words[kind]]
}

function area_of(rule: Invariant, facts: Facts): string {
  if (rule.files_total > rule.files.length) return ''
  const count = new Map<string, number>()
  for (const { path } of rule.files) {
    const area = facts.by_path.get(path)?.area
    if (area) count.set(area, (count.get(area) ?? 0) + 1)
  }
  return [...count].reduce((a, b) => (b[1] > a[1] ? b : a), ['', 0])[0]
}

export function rules_of(line: Line, facts: Facts): { behaviours: Behaviour[]; rules: Rule[]; promises: Map<number | null, Behaviour> } {
  const by_run = new Map(facts.bugs.flatMap((bug) => bug.runs.map((run) => [run.id, bug] as const)))
  const heads = new Map<string, Behaviour>()
  const by_id = new Map<number | null, Behaviour>([[0, reports]])
  for (const each of line.behaviours) {
    const said = each.kind === 'project' ? heading(each.words) : each.words
    const head = heads.get(`${each.source}\n${said}`) ?? { ...each, words: said, invariants: 0 }
    head.invariants += each.invariants
    heads.set(`${each.source}\n${said}`, head)
    by_id.set(each.id, head)
  }
  const rules = line.invariants.map(({ bugs, ...rest }): Rule => {
    const all = bugs.map((bug) => flaw_of(bug, by_run.get(bug.run ?? 0)))
    const [flaws, others] = [all.filter((f) => !f.is_other), all.filter((f) => f.is_other)]
    const [kind, said] = state_of({ bugs, ...rest }, flaws)
    return { ...rest, behaviour: by_id.get(rest.behaviour) ?? null, flaws, others, kind, said: rest.is_dropped && kind !== 'quiet' ? `${said}, no longer promised` : said, area: area_of({ bugs, ...rest }, facts) }
  })
  return { promises: by_id, behaviours: [...heads.values()], rules: rules.sort((a, b) => kinds.indexOf(a.kind) - kinds.indexOf(b.kind) || harms.indexOf(a.harm) - harms.indexOf(b.harm)) }
}

const title_most = 110
const title_least = 28
const stops = /[:;]|, (?:and|nor|so|but|including|whichever|rather)\b| and,| and (?:is )?never\b/g

export function title_of({ words: said }: { words: string }): string {
  const whole = said.replace(/\s+/g, ' ').trim()
  const stop = [...whole.matchAll(stops)].map(({ index }) => index).find((at) => at >= title_least && at <= title_most)
  if (stop !== undefined) return whole.slice(0, stop)
  return whole.length <= title_most ? whole.replace(/\.$/, '') : `${whole.slice(0, title_most).replace(/[\s,]+\S*$/, '')}…`
}

const flaws_in = (rules: Rule[], kind: Flaw['kind']) => {
  const own = rules.flatMap(({ flaws }) => flaws).filter((flaw) => flaw.kind === kind)
  return new Set(own.map((flaw) => flaw.known ?? flaw.id)).size
}

export const name_of = (book: { name?: string | null; words: string }) => book.name || title_of(book)

export function in_book(all: Rule[], id: number): { promise: Rule | undefined; rules: Rule[]; proven: number; tested: number; fixed: number; doing: string } {
  const rules = all.filter((rule) => rule.kind !== 'quiet' && rule.book === id && rule.id !== id)
  const promise = all.find((rule) => rule.id === id)
  const whole = promise ? [promise, ...rules] : rules
  const tested = flaws_in(whole, 'working')
  const is_looked = whole.some((rule) => rule.looks.some((look) => look.state === 'taken'))
  const doing = is_looked ? 'Being checked' : tested ? tested_as(whole.flatMap((rule) => rule.flaws.filter((flaw) => flaw.kind === 'working'))) : ''
  return { promise, rules, proven: flaws_in(whole, 'open'), tested, fixed: flaws_in(whole, 'fixed'), doing }
}

export const blocks_of = (rules: Rule[]) => rules.map((r) => ({ id: String(r.id), name: r.kind, size: 2 ** (harms.length - harms.indexOf(r.harm)), state: r.kind, stage: '' }))

export const held_by = (rules: Rule[], facts: Facts): Held =>
  new Map(facts.stations.map(({ name }) => {
    const own = rules.filter((r) => r.area === name)
    return [name, { bugs: own.flatMap((r) => r.flaws).filter((f) => f.kind === 'open').length, files: blocks_of(own) }]
  }))

export function said_of(rules: Rule[]): string {
  const { kind, said } = rules[0]!
  if (rules.length === 1) return said
  const count = rules.filter((r) => r.kind === kind).length
  return kind === 'checked' ? words[kind] : `${count} ${words[kind].toLowerCase()}`
}

export function touched(rules: Rule[], most = 2): string {
  const paths = [...new Set(rules.flatMap((r) => r.files.map((f) => f.path)))]
  if (paths.length === 0) return 'no files yet'
  const names = paths.slice(0, most).map((path) => known_as(path, paths))
  const count = Math.max(paths.length, ...rules.map((r) => r.files_total))
  const said = count > most ? [...names, many(count - most, 'more file')] : names
  return said.length > 1 ? `${said.slice(0, -1).join(', ')} and ${said.at(-1)}` : said[0]!
}

export const is_from = (path: string, { behaviour, formula, spans }: Pick<Rule, 'behaviour' | 'formula' | 'spans'>) => behaviour?.source === path || formula?.file === path || spans.some(({ source }) => source === path)

const saved_ms = 5000

export function written_by(run: Run, rules: Rule[], start: Behaviour | undefined): Rule[] {
  const until = (run.finished_ms ?? Infinity) + saved_ms
  return rules.filter((rule) => rule.behaviour?.id !== 0 && rule.added_ms >= run.started_ms - saved_ms && rule.added_ms <= until && (start ? rule.behaviour === start : is_from(run.file, rule)))
}
