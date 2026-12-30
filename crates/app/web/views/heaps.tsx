import { useMemo, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { base, many } from '../facts'
import type { Open } from '../health'
import { severities, severity_names } from '../health'
import type { Rule } from '../invariants'
import { name_of, title_of } from '../invariants'
import { to_file, to_inside } from '../links'
import { Agent, Words } from '../parts'
import type { RuleBook } from '../store'
import { use_rules } from './invariants'

type Heap = { name: string; said: string; href: string; bugs: Open[] }
type Group = { name: string; heaps: Heap[]; bugs: number }

export const sorts = ['Piles', 'Files', 'Invariants', 'Steps'] as const
export type Sort = (typeof sorts)[number]

const [heaps_first, heaps_first_phone] = [6, 3]
const elsewhere = 'Other files'
const [no_rule, no_action] = ['No invariant', 'No action yet']
const weight = (bugs: Open[]) => bugs.reduce((sum, { severity, is_proven }) => sum + 2 ** (severities.length - severities.indexOf(severity)) * (is_proven ? 2 : 1), 0)
const heavy_first = (a: { bugs: Open[] }, b: { bugs: Open[] }) => weight(b.bugs) - weight(a.bugs)

function gather<T>(items: T[], key: (item: T) => string): Map<string, T[]> {
  const all = new Map<string, T[]>()
  for (const item of items) {
    const own = all.get(key(item))
    if (own) own.push(item)
    else all.set(key(item), [item])
  }
  return all
}

function grouped(heaps: (Heap & { group: string })[]): Group[] {
  const groups = [...gather(heaps, ({ group }) => group)].map(([name, own]) => ({ name, heaps: own.sort(heavy_first), bugs: new Set(own.flatMap(({ bugs }) => bugs)).size }))
  const weight_of = (group: Group) => weight([...new Set(group.heaps.flatMap(({ bugs }) => bugs))])
  const is_last = ({ name }: Group) => [no_action, no_rule, elsewhere].indexOf(name)
  return groups.sort((a, b) => is_last(a) - is_last(b) || weight_of(b) - weight_of(a))
}

export const by_file = (facts: Facts, open: Open[]): Group[] =>
  grouped([...gather(open, ({ file }) => file)].map(([file, bugs]) => ({ group: facts.by_path.get(file)?.area ?? elsewhere, name: base(file) || 'Not known yet', said: file, href: facts.by_path.has(file) ? to_inside('file', file) : file ? to_file(file) : '', bugs })))

export function by_rule(open: Open[], rules: Rule[], books: RuleBook[]): Group[] {
  const of_bug = new Map<string, Set<Rule>>()
  const add = (key: string, rule: Rule) => of_bug.set(key, (of_bug.get(key) ?? new Set()).add(rule))
  for (const rule of rules) for (const flaw of rule.flaws) {
    if (rule.behaviour?.id === 0) continue
    add(`row ${flaw.id}`, rule)
    if (flaw.known) add(`bug ${flaw.known.id}`, rule)
  }
  const by_id = new Map(rules.map((rule) => [rule.id, rule]))
  const rules_of = (bug: Open) => {
    const known = of_bug.get(`${bug.is_proven ? 'bug' : 'row'} ${bug.id}`) ?? new Set<Rule>()
    const own = by_id.get(bug.rule ?? 0)
    return own ? [...known.add(own)] : [...known]
  }
  const shelved = new Map(books.map((book) => [book.id, book]))
  const pairs = open.flatMap((bug): { bug: Open; rule: Rule | undefined; book: RuleBook | undefined }[] => {
    const own = rules_of(bug)
    return own.length ? own.map((rule) => ({ bug, rule, book: shelved.get(rule.book ?? rule.id) })) : [{ bug, rule: undefined, book: undefined }]
  })
  const heaps = gather(pairs, ({ rule, book }) => (book ? `book ${book.id}` : rule ? `rule ${rule.id}` : ''))
  return grouped([...heaps.values()].map((own) => {
    const { rule, book } = own[0]!
    const bugs = [...new Set(own.map(({ bug }) => bug))]
    if (book) return { group: book.action || no_action, name: name_of(book), said: book.words, href: to_inside('book', book.id), bugs }
    if (rule) return { group: no_action, name: title_of(rule), said: rule.words, href: to_inside('rule', rule.id), bugs }
    return { group: no_rule, name: 'Found without one', said: '', href: '', bugs }
  }))
}

function Pieces({ bugs }: { bugs: Open[] }) {
  const sorted = [...bugs].sort((a, b) => Number(b.is_proven) - Number(a.is_proven) || severities.indexOf(a.severity) - severities.indexOf(b.severity))
  return <span class="pieces" aria-hidden="true">{sorted.map((bug) => <i key={`${bug.is_proven} ${bug.id}`} data-harm={bug.is_proven ? bug.severity : 'claimed'} data-now={bug.is_now ? '' : undefined} title={`${bug.title}, ${severity_names[bug.severity].toLowerCase()}`}>{bug.is_now && <Agent size={14} mood="inside" />}</i>)}</span>
}

function Card({ group }: { group: Group }) {
  const [all, show] = useState(false)
  const shown = all ? group.heaps : group.heaps.slice(0, innerWidth < 700 ? heaps_first_phone : heaps_first)
  const more = group.heaps.length - shown.length
  return (
    <section class="heap">
      <div><Words firm>{group.name}</Words><Words firm tone="bug">{String(group.bugs)}</Words></div>
      {shown.map(({ name, said, href, bugs }) => <a key={`${said} ${name}`} {...(href ? { href, 'data-press': '' } : {})} title={said || name} aria-label={`${name}, ${many(bugs.length, 'open bug')}`}><Words kind="small" firm cut>{name}</Words><Pieces bugs={bugs} /></a>)}
      {more > 0 && <button class="more" onClick={() => show(true)}><Words kind="small" firm>{`+${more}`}</Words></button>}
    </section>
  )
}

export function Heaps({ facts, open, sort }: { facts: Facts; open: Open[]; sort: Exclude<Sort, 'Piles' | 'Steps'> }) {
  const found = use_rules(facts)
  const groups = useMemo(() => (sort === 'Files' ? by_file(facts, open) : found ? by_rule(open, found.rules, found.books) : []), [facts, open, found, sort])
  if (sort === 'Invariants' && found === undefined) return <div class="wait" />
  return <div class="heaps">{groups.map((group) => <Card key={group.name} group={group} />)}</div>
}
