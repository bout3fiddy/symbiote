import { useEffect, useMemo, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { many } from '../facts'
import { Head } from '../head'
import type { Kind, Rule } from '../invariants'
import { in_book, is_undecided, kinds, looked, name_of, title_of, words } from '../invariants'
import { to_inside, to_view } from '../links'
import { Empty, Field, Row, State, Tally, Words } from '../parts'
import type { Behaviour, RuleBook } from '../store'
import { List, More, Unread, use_rules } from './invariants'

type Entry = { id: string; name: string; said: string; harm: string; group: string; promise?: Rule | undefined; rules: Rule[]; bugs: number; doing: string }

const wide_from = 1000
const hits_first = 12
const rules_first = 12
const bugs_most = 3
const apart = 'Not in a book'
const is_untold = ({ kind, said }: Rule) => kind === 'bare' && said === words.bare
const letters = new Intl.Collator('en-GB')
const to_entry = (id: string) => to_view(`rules/${id}`)

function entries_of(rules: Rule[], books: RuleBook[], behaviours: Behaviour[]): Entry[] {
  const filed = new Set(books.map(({ id }) => id))
  const shelved = books.map((book): Entry => {
    const { promise, rules: own, proven, doing } = in_book(rules, book.id)
    return { id: String(book.id), name: name_of(book), said: book.words, harm: book.harm, group: proven ? 'Broken' : 'Holding or not checked yet', promise, rules: promise?.kind === 'open' ? [promise, ...own] : own, bugs: proven, doing }
  })
  const loose = rules.filter((rule) => !filed.has(rule.id) && !filed.has(rule.book ?? 0))
  const rest = loose.filter((rule) => rule.kind !== 'quiet' && rule.behaviour?.id !== 0 && !is_undecided(rule))
  const kept = books.length ? [] : behaviours.filter(({ id }) => id !== 0).flatMap((each): Entry[] => {
    const own = rest.filter(({ behaviour }) => behaviour === each)
    const bugs = own.filter(({ kind }) => kind === 'open').length
    return own.length ? [{ id: `promise-${each.id}`, name: title_of(each), said: each.words, harm: '', group: bugs ? 'Broken' : 'Holding or not checked yet', rules: own, bugs, doing: '' }] : []
  })
  const known = new Set(kept.flatMap(({ rules: own }) => own))
  const more = [
    { id: 'undecided', name: 'A person has to decide', said: 'Symbiote leaves these alone until then.', rules: rules.filter(is_undecided) },
    { id: 'loose', name: 'In no book yet', said: 'Rules that no book has taken in so far.', rules: rest.filter((rule) => !known.has(rule)) },
    { id: 'reports', name: 'Reports without a rule', said: 'Bugs somebody reported. Symbiote looks for each in the files it may be in.', rules: loose.filter((rule) => rule.kind !== 'quiet' && rule.behaviour?.id === 0) },
    { id: 'closed', name: 'Closed rules', said: 'Symbiote no longer checks these.', rules: rules.filter(({ kind }) => kind === 'quiet') },
  ].filter(({ rules: own }) => own.length).map((each): Entry => ({ ...each, harm: '', group: apart, bugs: each.rules.filter(({ kind }) => kind === 'open').length, doing: '' }))
  const by_name = (a: Entry, b: Entry) => letters.compare(a.name, b.name)
  const all = [...shelved, ...kept]
  return [...all.filter(({ bugs }) => bugs).sort((a, b) => b.bugs - a.bugs || by_name(a, b)), ...all.filter(({ bugs }) => !bugs).sort(by_name), ...more]
}

const fits = (wanted: string[], text: string) => wanted.every((word) => text.includes(word))
const text_of = (rule: Rule) => [rule.words, ...rule.files.map(({ path }) => path), ...rule.flaws.map((flaw) => flaw.words)].join('\n').toLowerCase()

function Counts({ rules }: { rules: Rule[] }) {
  const count = (kind: Kind) => rules.filter((rule) => rule.kind === kind).length
  const notes: [Kind, string][] = [
    ['open', count('open') ? 'a test shows each one' : 'no test shows one'],
    ['working', 'right now'],
    ['bare', `${Math.round((100 * count('bare')) / rules.length)}% of them all`],
    ['checked', `and ${count('fixed')} with a bug fixed`],
  ]
  return <div class="days">{notes.map(([kind, note]) => <Tally key={kind} value={count(kind).toLocaleString('en-GB')} name={words[kind]} note={note} />)}</div>
}

function note_of(rule: Rule): string {
  const open = rule.flaws.filter(({ kind }) => kind === 'open').map((flaw) => flaw.words)
  if (open.length) return `${open.slice(0, bugs_most).join('. ')}${open.length > bugs_most ? `, and ${many(open.length - bugs_most, 'more bug')}` : ''}`
  return rule.files_total ? `Kept by ${many(rule.files_total, 'file')}` : ''
}

const RuleList = ({ rules, first, note }: { rules: Rule[]; first: number; note: (rule: Rule) => string }) =>
  <List stacked items={rules} first={first} row={(rule, last) => <Row key={rule.id} href={to_inside('rule', rule.id)} title={rule.words} note={note(rule)} end={is_untold(rule) ? <span /> : <State kind={rule.kind} word={rule.said} />} last={last} />} />

function Index({ entries, chosen, counts }: { entries: Entry[]; chosen: string; counts: Map<string, number> | null }) {
  const groups = [...new Set(entries.map(({ group }) => group))]
  return (
    <nav class="index" aria-label="Rule books">
      {groups.map((group) => (
        <section key={group}>
          <Words kind="small" firm tone="quiet">{group}</Words>
          <div>{entries.filter((each) => each.group === group).map(({ id, name, rules, bugs, doing }) => (
            <a key={id} data-press="" href={to_entry(id)} data-state={bugs ? 'open' : doing ? 'working' : rules.some(({ kind }) => ['checked', 'fixed'].includes(kind)) ? 'checked' : 'bare'} aria-current={id === chosen ? 'true' : undefined}>
              <Words kind="small" firm>{name}</Words><Words kind="small" tone={bugs && !counts ? 'bug' : 'quiet'}>{String(counts?.get(id) ?? (bugs || rules.length))}</Words>
            </a>
          ))}</div>
        </section>
      ))}
    </nav>
  )
}

function Bugs({ rule }: { rule: Rule }) {
  const open = rule.flaws.filter(({ kind }) => kind === 'open')
  if (!open.length) return null
  return (
    <ul>
      {open.slice(0, bugs_most).map(({ id, words: said, known }) => <li key={id} data-state="open"><a class="leaf" data-press="" href={known ? to_inside('bug', known.id) : to_inside('rule', rule.id)}><Words kind="small" tone="bug">{said}</Words></a></li>)}
      {open.length > bugs_most && <li data-state="open"><a class="leaf" data-press="" href={to_inside('rule', rule.id)}><Words kind="small" firm tone="bug">{many(open.length - bugs_most, 'more bug')}</Words></a></li>}
    </ul>
  )
}

function Tree({ said, promise, rules }: { said: string; promise: Rule | undefined; rules: Rule[] }) {
  const is_broken = promise?.kind === 'open'
  return (
    <div class="tree">
      <a class="root" data-state={is_broken ? 'open' : 'bare'} {...(promise ? { href: to_inside('rule', promise.id), 'data-press': '' } : {})}><Words firm>{said}</Words></a>
      {is_broken && <Bugs rule={promise} />}
      <ul>
        {rules.map((rule) => (
          <li key={rule.id} data-state={rule.kind}>
            <a class="node" data-press="" href={to_inside('rule', rule.id)}><Words>{rule.words}</Words>{!is_untold(rule) && <State kind={rule.kind} word={rule.said} />}</a>
            <Bugs rule={rule} />
          </li>
        ))}
      </ul>
    </div>
  )
}

function Book({ entry, narrow, before, after }: { entry: Entry; narrow: boolean; before: Entry | undefined; after: Entry | undefined }) {
  const { id, name, said, harm, group, promise, bugs } = entry
  const rules = entry.rules.filter((rule) => rule !== promise)
  const bare = rules.filter(is_untold).length
  const facts = [many(rules.length, 'rule'), bare === rules.length ? 'not checked yet' : bare ? `${bare} not checked yet` : '', harm ? `${harm} if it breaks` : ''].filter(Boolean).join(', ')
  const is_tree = group !== apart
  return (
    <article class="book">
      {!narrow && <div class="part"><div><Words kind="title">{name}</Words>{!is_tree && <Words>{said}</Words>}</div></div>}
      <div class="under">
        <span class="told"><Words kind="small" tone="quiet">{facts}</Words>{bugs > 0 && <State kind="open" word={many(bugs, 'open bug')} />}</span>
        {harm && <a class="link" href={to_inside('book', id)}><Words kind="small" firm>Files and figures</Words></a>}
      </div>
      {is_tree ? <Tree key={id} said={said} promise={promise} rules={rules} /> : <RuleList key={id} rules={rules} first={rules_first} note={note_of} />}
      <div class="turn">
        {before ? <a class="plain" data-press="" href={to_entry(before.id)}><Words kind="small" tone="quiet">Previous</Words><Words kind="small" firm>{before.name}</Words></a> : <span />}
        {after ? <a class="plain" data-press="" href={to_entry(after.id)}><Words kind="small" tone="quiet">Next</Words><Words kind="small" firm>{after.name}</Words></a> : <span />}
      </div>
    </article>
  )
}

function use_keys(before: Entry | undefined, after: Entry | undefined) {
  useEffect(() => {
    const press = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey || document.querySelector('dialog[open]') || (e.target as Element).closest('input')) return
      const next = e.key === 'ArrowRight' ? after : e.key === 'ArrowLeft' ? before : undefined
      if (next) location.replace(to_entry(next.id))
    }
    addEventListener('keydown', press)
    return () => removeEventListener('keydown', press)
  }, [before?.id, after?.id])
}

export function Rules({ facts, asked, size }: { facts: Facts; asked: string; size: number }) {
  const found = use_rules(facts)
  const [find, seek] = useState('')
  const narrow = size < wide_from
  const every = found?.rules ?? []
  const entries = useMemo(() => (found ? entries_of(found.rules, found.books, found.behaviours) : []), [found])
  const texts = useMemo(() => new Map(every.map((rule) => [rule, text_of(rule)])), [found])
  const wanted = find.toLowerCase().split(/\s+/).filter(Boolean)
  const hits = wanted.length ? entries.flatMap((entry) => {
    const is_named = fits(wanted, `${entry.name}\n${entry.said}`.toLowerCase())
    const own = entry.rules.filter((rule) => is_named || fits(wanted, texts.get(rule)!))
    return own.length || is_named ? [{ entry, own }] : []
  }) : null
  const listed = hits ? hits.map(({ entry }) => entry) : entries
  const entry = entries.find(({ id }) => id === asked) ?? (narrow || hits ? undefined : entries[0])
  const at = entry ? entries.indexOf(entry) : -1
  const [before, after] = at < 0 ? [undefined, undefined] : [entries[at - 1], entries[at + 1]]
  use_keys(before, after)
  useEffect(() => { document.querySelector('.index [aria-current]')?.scrollIntoView({ block: 'nearest' }) }, [entry?.id])
  const rules = every.filter((rule) => rule.kind !== 'quiet' && rule.behaviour?.id !== 0)
  const broken = rules.filter(({ kind }) => kind === 'open').length
  const seen = rules.filter((rule) => rule.looks.some(looked)).length
  const type = (e: Event) => {
    seek((e.target as HTMLInputElement).value)
    if (asked) location.replace(to_view('rules'))
  }
  if (narrow && entry) return <><Head title={entry.name} back="Rules" to={to_view('rules')} note={entry.group === apart ? entry.said : ''} crowd={false} /><div class="grid"><div class="full"><Book entry={entry} narrow before={before} after={after} /></div></div></>
  const results = hits && <article class="book"><RuleList key={wanted.join(' ')} rules={[...new Set(hits.flatMap(({ own }) => own))].sort((a, b) => kinds.indexOf(a.kind) - kinds.indexOf(b.kind))} first={hits_first} note={(rule) => hits.find(({ own }) => own.includes(rule))!.entry.name} /></article>
  const none = hits?.length === 0 && <Empty title="No rule says that" body="Try another word, or part of a file name." />
  return (
    <>
      <Head title="Rules" note={rules.length ? `${many(rules.length, 'rule')} that must always hold${size < 1100 ? `, ${Math.round((100 * seen) / rules.length)}% looked at` : ''}` : 'What must always hold'} bugs={broken && size < 1100 ? `${broken} broken now` : ''}>
        {size >= 1100 && rules.length > 0 && <Counts rules={rules} />}
      </Head>
      <div class="grid reader">
        {found === undefined && <div class="full"><div class="wait" /></div>}
        {found === null && <div class="full"><Unread /></div>}
        {found && !entries.length && <div class="full"><Empty title="No rule yet" body="They show here once Symbiote has read what the project promises." /></div>}
        {entries.length > 0 && <>
          <div class="rail">
            <div class="seek" onInput={type}><Field value={find} hint={`Find one of ${many(rules.length, 'rule')}`} /></div>
            <More count={found!.more} one="rule" />
            {none || (narrow && results) || <Index entries={listed} chosen={entry?.id ?? ''} counts={hits && new Map(hits.map(({ entry: { id }, own }) => [id, own.length]))} />}
          </div>
          {!narrow && <div class="pane" key={entry?.id ?? 'found'}>{entry ? <Book entry={entry} narrow={false} before={before} after={after} /> : results}</div>}
        </>}
      </div>
    </>
  )
}
