import { useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { base, many } from '../facts'
import type { Rule } from '../invariants'
import { blocks_of, in_book, kinds, name_of, title_of, words } from '../invariants'
import { to_inside, to_view } from '../links'
import { Area, Book, Empty, Figure, Key, Row, State, Words } from '../parts'
import type { RuleBook } from '../store'
import { Wide } from '../whole'
import { List, RuleRows, use_rules } from './invariants'

const shelf_most = 8
const shelf_narrow = 4
const files_most = 6
const harms = ['critical', 'high', 'medium', 'low']
type Inside = Map<number, ReturnType<typeof in_book>>
const worst_first = (inside: Inside) => (a: RuleBook, b: RuleBook) =>
  inside.get(b.id)!.proven - inside.get(a.id)!.proven || inside.get(b.id)!.tested - inside.get(a.id)!.tested || harms.indexOf(a.harm) - harms.indexOf(b.harm) || b.rules - a.rules

export function Shelf({ facts, narrow }: { facts: Facts; narrow: boolean }) {
  const found = use_rules(facts)
  const [is_all, open] = useState(false)
  const inside: Inside = new Map(found?.books.map((book) => [book.id, in_book(found.rules, book.id)]))
  const books = [...(found?.books ?? [])].sort(worst_first(inside))
  if (!found || !books.length) return null
  const most = narrow ? shelf_narrow : shelf_most
  const shown = is_all ? books : books.slice(0, most)
  const seen = kinds.filter((kind) => kind !== 'quiet' && shown.some(({ id }) => [inside.get(id)!].some(({ promise, rules }) => promise?.kind === kind || rules.some((rule) => rule.kind === kind))))
  return (
    <div class="full ruled opens">
      <div class="title"><div><Words kind="title">Rule books</Words><Words kind="small" tone="quiet">Each book is one promise. The wide block is the promise itself, and each small one is a rule that keeps it.</Words></div></div>
      <div class="shelf">{shown.map((book) => <Book key={book.id} title={name_of(book)} said={book.name ? title_of(book) : ''} harm={book.harm} promise={inside.get(book.id)!.promise?.kind ?? 'bare'} rules={inside.get(book.id)!.rules.map((rule) => rule.kind)} counts={[{ value: String(book.rules), label: book.rules === 1 ? 'rule' : 'rules' }, ...(book.looks === undefined ? [] : [{ value: String(book.looks), label: book.looks === 1 ? 'look' : 'looks' }])]} broken={inside.get(book.id)!.proven} href={to_inside('book', book.id)} />)}</div>
      <div class="under"><Key>{seen.map((kind) => <State key={kind} kind={kind} word={words[kind]} />)}</Key><Words kind="small" tone="quiet">The darker its back, the worse if it breaks.</Words></div>
      <div class="foot plainly">
        {books.length > most ? <button class="link follow" onClick={() => open(!is_all)}><Words kind="small" firm>{is_all ? 'Show fewer' : `All ${books.length} books`}</Words></button> : <span />}
        {(found.unfiled ?? 0) > 0 && <a class="link" href={to_view('invariants')}><Words kind="small" firm>{many(found.unfiled!, 'rule in no book', 'rules in no book')}</Words></a>}
      </div>
    </div>
  )
}

const wall_tall = 58
const wall_most = 15
const wall_narrow = 6

export function Wall({ books, rules, busy, narrow }: { books: RuleBook[]; rules: Rule[]; busy?: Set<string>; narrow: boolean }) {
  const drawn = (own: Rule[], id = 0) => blocks_of(own).map((block) => ({ ...block, size: block.id === String(id) ? 3 * block.size : block.size, state: busy?.has(block.id) ? 'working' : block.state }))
  const known = new Set(books.map((book) => book.id))
  const inside: Inside = new Map(books.map((book) => [book.id, in_book(rules, book.id)]))
  const loose = rules.filter((rule) => !known.has(rule.id) && !known.has(rule.book ?? 0))
  const [is_all, open] = useState(false)
  const most = narrow ? wall_narrow : wall_most
  const sorted = [...books].sort(worst_first(inside))
  const press = (e: MouseEvent) => {
    const id = (e.target as Element).closest('[data-file]')?.getAttribute('data-file')
    if (id) location.hash = to_inside('rule', id)
  }
  return (
    <div class="wall shelved" onClick={press}>
      {(is_all ? sorted : sorted.slice(0, most)).map((book) => {
        const { promise, rules: own, proven } = inside.get(book.id)!
        return (
          <div key={book.id}>
            <a class="plain" href={to_inside('book', book.id)}><Words kind="small" firm cut>{name_of(book)}</Words>{proven > 0 && <Words kind="small" firm tone="bug">{many(proven, 'bug')}</Words>}</a>
            <Wide>{(wide) => <Area small named={false} name="" bugs={0} files={drawn(promise ? [promise, ...own] : own, book.id)} wide={wide} tall={wall_tall} />}</Wide>
          </div>
        )
      })}
      {books.length > most && <div class="loose"><button class="more" onClick={() => open(!is_all)}><Words kind="small" firm>{is_all ? 'Show fewer' : `Show all ${books.length} books`}</Words></button></div>}
      {loose.length > 0 && (
        <div class="loose">
          <a class="plain" href={to_view('invariants')}><Words kind="small" firm>{books.length ? 'In no book yet' : 'Rules'}</Words><Words kind="small" tone="quiet">{many(loose.length, 'rule')}</Words></a>
          <Wide>{(wide) => <Area small={books.length > 0} named={false} name="" bugs={0} files={drawn(loose)} wide={wide} tall={narrow ? 150 : 100} />}</Wide>
        </div>
      )}
    </div>
  )
}

export function BookRows({ books, rules, first = 8 }: { books: RuleBook[]; rules: Rule[]; first?: number }) {
  const inside: Inside = new Map(books.map((book) => [book.id, in_book(rules, book.id)]))
  return (
    <List items={[...books].sort(worst_first(inside))} first={first} stacked row={(book, last) => {
      const { proven, doing } = inside.get(book.id)!
      return <Row key={book.id} href={to_inside('book', book.id)} title={name_of(book)} note={`${many(book.rules, 'rule')}. ${book.words}`} end={proven ? <State kind="open" word={many(proven, 'open bug')} /> : doing ? <State kind="working" word={doing} /> : <span />} last={last} />
    }} />
  )
}

function files_of(rules: Rule[]): { path: string; rules: number; broken: number }[] {
  const all = new Map<string, { path: string; rules: number; broken: number }>()
  for (const rule of rules) {
    for (const { path } of rule.files) {
      const each = all.get(path) ?? { path, rules: 0, broken: 0 }
      each.rules += 1
      each.broken += rule.flaws.filter((flaw) => flaw.kind === 'open' && flaw.known?.file === path).length
      all.set(path, each)
    }
  }
  return [...all.values()].sort((a, b) => b.broken - a.broken || b.rules - a.rules)
}

export function BookIn({ facts, id }: { facts: Facts; id: number }) {
  const found = use_rules(facts)
  if (found === undefined) return <div class="wait" />
  const book = found?.books.find((each) => each.id === id)
  if (!found || !book) return <Empty title="That book is not here" body="Its promise may have been taken out since." mood="asleep" />
  const { promise, rules, proven, tested, fixed } = in_book(found.rules, id)
  const all = promise ? [promise, ...rules] : rules
  const files = files_of(all)
  const press = (e: MouseEvent) => {
    const at = (e.target as Element).closest('[data-file]')?.getAttribute('data-file')
    if (at) location.hash = to_inside('rule', at)
  }
  return (
    <>
      <div class="told"><div><Words kind="title">{book.words}</Words><Words kind="small" tone="quiet">{`${book.harm[0]!.toUpperCase()}${book.harm.slice(1)} if it breaks`}</Words></div></div>
      <div class="figures">
        <Figure value={String(book.rules)} label={book.rules === 1 ? 'rule' : 'rules'} />
        {book.looks !== undefined && <Figure value={String(book.looks)} label={book.looks === 1 ? 'look finished' : 'looks finished'} />}
        {book.places_open !== undefined && <Figure value={String(book.places_open)} label={book.places_open === 1 ? 'place waiting for a look' : 'places waiting for a look'} />}
        <Figure value={String(proven)} label={proven === 1 ? 'open bug' : 'open bugs'} tone={proven ? 'bug' : 'ink'} />
        {tested > 0 && <Figure value={String(tested)} label="found, not proven yet" />}
        <Figure value={String(fixed)} label={fixed === 1 ? 'bug fixed' : 'bugs fixed'} />
      </div>
      <section class="part">
        <div class="tiles wall" onClick={press}><Wide>{(wide) => <Area named={false} name="Rules" bugs={0} files={blocks_of(all).map((block) => (block.id === String(id) ? { ...block, size: 3 * block.size } : block))} wide={wide} tall={150} />}</Wide></div>
        <Key>{kinds.filter((kind) => all.some((rule) => rule.kind === kind)).map((kind) => <State key={kind} kind={kind} word={words[kind]} />)}</Key>
      </section>
      <section class="part"><div><Words kind="title">The promise and its rules</Words><Words kind="small" tone="quiet">Press one for its bugs, its files and where it comes from.</Words></div><RuleRows rules={all} note={(rule) => (rule.id === id ? (rule.files_total ? `The promise itself, kept by ${many(rule.files_total, 'file')}` : 'The promise itself') : rule.files_total ? `Kept by ${many(rule.files_total, 'file')}` : 'No files found for it yet')} /></section>
      {files.length > 0 && <section class="part"><div><Words kind="title">Files that keep it</Words></div><div class="list">{files.slice(0, files_most).map((file, k, shown) => <Row key={file.path} href={to_inside('file', file.path)} title={base(file.path)} note={many(file.rules, 'rule')} end={file.broken ? <State kind="open" word={many(file.broken, 'bug')} /> : <span />} last={k === shown.length - 1} />)}</div></section>}
    </>
  )
}
