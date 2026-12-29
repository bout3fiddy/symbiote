import type { Facts } from '../facts'
import { base, many } from '../facts'
import type { Rule } from '../invariants'
import { blocks_of, in_book, kinds, words } from '../invariants'
import { to_inside } from '../links'
import { Area, Empty, Figure, Key, Row, State, Words } from '../parts'
import { Wide } from '../whole'
import { RuleRows, use_rules } from './invariants'

const files_most = 6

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
