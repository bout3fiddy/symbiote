import { useEffect, useMemo, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { many } from '../facts'
import { Head } from '../head'
import type { Kind, Rule } from '../invariants'
import { in_book, is_undecided, kinds, name_of, title_of, words } from '../invariants'
import { use_rules } from '../known'
import { to_inside, to_view } from '../links'
import { Agent, Choice, Empty, Field, Row, State, Tally, Words } from '../parts'
import type { Behaviour, RuleBook } from '../store'
import { List, More, Unread } from './invariants'

type Entry = { id: string; name: string; said: string; harm: string; action: string; promise?: Rule | undefined; rules: Rule[]; bugs: number; doing: string }
type Action = { name: string; entries: Entry[]; rules: Rule[]; bugs: number; busy: boolean }
type Sort = { id: string; name: string; state: string; rules: Rule[] }

const wide_from = 1000
const rules_first = 40
const rules_first_narrow = 12
const bugs_most = 3
const every_rule = 'all'
const under = 'in:'
const no_action = 'No action yet'
const is_untold = ({ kind, said }: Rule) => kind === 'bare' && said === words.bare
const letters = new Intl.Collator('en-GB')
const to_part = (part: string) => to_view(`invariants/${encodeURIComponent(part)}`)
const worst_first = (a: { bugs: number; name: string }, b: { bugs: number; name: string }) => b.bugs - a.bugs || letters.compare(a.name, b.name)

function entries_of(rules: Rule[], books: RuleBook[], behaviours: Behaviour[]): Entry[] {
  if (books.length) return books.map((book) => {
    const { promise, rules: own, proven, doing } = in_book(rules, book.id)
    return { id: String(book.id), name: name_of(book), said: book.words, harm: book.harm, action: book.action ?? '', promise, rules: promise?.kind === 'open' ? [promise, ...own] : own, bugs: proven, doing }
  })
  return behaviours.filter(({ id }) => id !== 0).flatMap((each) => {
    const own = rules.filter((rule) => rule.behaviour === each && rule.kind !== 'quiet' && !is_undecided(rule))
    return own.length ? [{ id: `promise-${each.id}`, name: title_of(each), said: each.words, harm: '', action: '', rules: own, bugs: own.filter(({ kind }) => kind === 'open').length, doing: '' }] : []
  })
}

function actions_of(entries: Entry[]): Action[] {
  const names = [...new Set(entries.map(({ action }) => action))]
  return names.map((name) => {
    const own = entries.filter(({ action }) => action === name).sort(worst_first)
    const rules = [...new Set(own.flatMap((entry) => entry.rules))].sort((a, b) => kinds.indexOf(a.kind) - kinds.indexOf(b.kind))
    return { name, entries: own, rules, bugs: own.reduce((sum, { bugs }) => sum + bugs, 0), busy: own.some(({ doing }) => doing !== '') }
  }).sort((a, b) => Number(a.name === '') - Number(b.name === '') || worst_first(a, b))
}

function sorts_of(rules: Rule[], entries: Entry[]): Sort[] {
  const held = new Set(entries.flatMap(({ promise, rules: own }) => (promise ? [promise, ...own] : own)))
  const live = rules.filter((rule) => rule.kind !== 'quiet' && rule.behaviour?.id !== 0)
  const shown: Kind[] = ['open', 'working', 'bare', 'fixed', 'checked']
  const rest = [
    { id: 'security', name: 'Security', state: '', rules: live.filter(({ security }) => security) },
    { id: 'undecided', name: 'A person has to decide', state: '', rules: rules.filter(is_undecided) },
    { id: 'loose', name: 'In no book yet', state: '', rules: live.filter((rule) => !held.has(rule) && !is_undecided(rule)) },
    { id: 'reports', name: 'Reports without a rule', state: '', rules: rules.filter((rule) => rule.kind !== 'quiet' && rule.behaviour?.id === 0) },
    { id: 'closed', name: 'Closed', state: '', rules: rules.filter(({ kind }) => kind === 'quiet') },
  ].filter(({ rules: own }) => own.length)
  return [{ id: every_rule, name: 'All', state: '', rules: live }, ...shown.map((kind) => ({ id: kind, name: words[kind], state: kind, rules: live.filter((rule) => rule.kind === kind) })), ...rest]
}

const fits = (wanted: string[], text: string) => wanted.every((word) => text.includes(word))
const text_of = (rule: Rule) => [rule.words, ...rule.files.map(({ path }) => path), ...rule.flaws.map((flaw) => flaw.words)].join('\n').toLowerCase()

function Counts({ rules }: { rules: Rule[] }) {
  const count = (kind: Kind) => rules.filter((rule) => rule.kind === kind).length
  const shown: Kind[] = ['open', 'working', 'bare', 'fixed', 'checked']
  return <div class="days">{shown.map((kind) => <Tally key={kind} value={count(kind).toLocaleString('en-GB')} name={words[kind]} note="" />)}</div>
}

const Squares = ({ rules }: { rules: Rule[] }) => <span class="squares" aria-hidden="true">{rules.map(({ id, kind }) => <i key={id} data-state={kind} />)}</span>

function Actions({ actions, chosen }: { actions: Action[]; chosen: string }) {
  return (
    <nav class="acts" aria-label="Actions">
      {actions.map(({ name, entries, rules, bugs, busy }) => (
        <a key={name} data-press="" href={to_part(`${under}${name}`)} aria-current={name === chosen ? 'true' : undefined} title={[many(entries.length, 'book'), many(rules.length, 'rule'), many(bugs, 'open bug')].join(', ')}>
          <span><Words firm>{name || no_action}</Words>{busy && <Agent size={16} seed={rules.length} />}<Words firm tone={bugs ? 'bug' : 'quiet'}>{String(bugs)}</Words></span>
          <Squares rules={rules} />
        </a>
      ))}
    </nav>
  )
}

function Index({ entries, chosen }: { entries: Entry[]; chosen: string }) {
  return (
    <nav class="index" aria-label="Rule books">
      {entries.map(({ id, name, rules, bugs, doing }) => (
        <a key={id} data-press="" href={to_part(id)} data-state={bugs ? 'open' : doing ? 'working' : rules.some(({ kind }) => ['checked', 'fixed'].includes(kind)) ? 'checked' : 'bare'} aria-current={id === chosen ? 'true' : undefined} title={many(rules.length, 'rule')}>
          <Words kind="small" firm>{name}</Words>{bugs > 0 && <Words kind="small" firm tone="bug">{String(bugs)}</Words>}
        </a>
      ))}
    </nav>
  )
}

function Sorts({ sorts, chosen, fit }: { sorts: Sort[]; chosen: string; fit: (rule: Rule) => boolean }) {
  return (
    <nav class="index sorts" aria-label="Kinds of rules">
      {sorts.map(({ id, name, state, rules }) => (
        <a key={id} data-press="" href={to_part(id)} data-state={state || 'none'} aria-current={id === chosen ? 'true' : undefined}>
          <Words kind="small" firm>{name}</Words><Words kind="small" tone="quiet">{rules.filter(fit).length.toLocaleString('en-GB')}</Words>
        </a>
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
  const { id, name, said, harm, promise, bugs } = entry
  const rules = entry.rules.filter((rule) => rule !== promise)
  return (
    <article class="book">
      {!narrow && <Words kind="title">{name}</Words>}
      <div class="under">
        <span class="told"><Words kind="small" tone="quiet">{many(rules.length, 'rule')}</Words>{bugs > 0 && <State kind="open" word={many(bugs, 'open bug')} />}</span>
        {harm && <a class="link" href={to_inside('book', id)}><Words kind="small" firm>More</Words></a>}
      </div>
      <Tree key={id} said={said} promise={promise} rules={rules} />
      {narrow && <div class="turn">
        {before ? <a class="plain" data-press="" href={to_part(before.id)}><Words kind="small" tone="quiet">Previous</Words><Words kind="small" firm>{before.name}</Words></a> : <span />}
        {after ? <a class="plain" data-press="" href={to_part(after.id)}><Words kind="small" tone="quiet">Next</Words><Words kind="small" firm>{after.name}</Words></a> : <span />}
      </div>}
    </article>
  )
}

function use_keys(before: Entry | undefined, after: Entry | undefined) {
  useEffect(() => {
    const press = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey || document.querySelector('dialog[open]') || (e.target as Element).closest('input')) return
      const next = e.key === 'ArrowRight' ? after : e.key === 'ArrowLeft' ? before : undefined
      if (next) location.replace(to_part(next.id))
    }
    addEventListener('keydown', press)
    return () => removeEventListener('keydown', press)
  }, [before?.id, after?.id])
}

function RuleList({ sort, entries, find, first }: { sort: Sort; entries: Entry[]; find: string; first: number }) {
  const homes = useMemo(() => new Map(entries.flatMap(({ name, promise, rules }) => (promise ? [promise, ...rules] : rules).map((rule) => [rule, name] as const))), [entries])
  if (!sort.rules.length) return <Empty title={find ? 'No rule says that' : 'None'} body="" />
  return <List key={`${sort.id} ${find}`} stacked items={sort.rules} first={first} row={(rule, last) => <Row key={rule.id} href={to_inside('rule', rule.id)} title={rule.words} note={homes.get(rule) ?? ''} end={is_untold(rule) ? <span /> : <State kind={rule.kind} word={rule.said} />} last={last} />} />
}

export function Invariants({ facts, asked, size }: { facts: Facts; asked: string; size: number }) {
  const found = use_rules(facts)
  const [find, seek] = useState('')
  const [clears, clear] = useState(0)
  const narrow = size < wide_from
  const { entries, actions, sorts } = useMemo(() => {
    const all = found ? entries_of(found.rules, found.books, found.behaviours) : []
    const groups = actions_of(all)
    return { entries: groups.flatMap((each) => each.entries), actions: groups, sorts: sorts_of(found?.rules ?? [], all) }
  }, [found])
  const texts = useMemo(() => new Map(entries.flatMap(({ name, action, promise, rules }) => (promise ? [promise, ...rules] : rules).map((rule) => [rule, `${name}\n${action}\n`.toLowerCase()] as const))), [entries])
  const wanted = find.toLowerCase().split(/\s+/).filter(Boolean)
  const fit = (rule: Rule) => !wanted.length || fits(wanted, `${texts.get(rule) ?? ''}${text_of(rule)}`)
  const sort = sorts.find(({ id }) => id === asked) ?? (asked === every_rule || (found && !entries.length) ? sorts[0] : undefined)
  const is_grouped = actions.some(({ name }) => name !== '')
  const picked = entries.find(({ id }) => id === asked)
  const action = actions.find(({ name, entries: own }) => (picked ? own.includes(picked) : asked === `${under}${name}`)) ?? (narrow && is_grouped ? undefined : actions[0])
  const entry = sort ? undefined : picked ?? (narrow ? undefined : action?.entries[0])
  const at = entry ? entries.indexOf(entry) : -1
  const [before, after] = at < 0 ? [undefined, undefined] : [entries[at - 1], entries[at + 1]]
  use_keys(before, after)
  useEffect(() => { for (const each of document.querySelectorAll('.reader [aria-current]')) each.scrollIntoView({ block: 'nearest' }) }, [entry?.id])
  useEffect(() => {
    if (sort || !find) return
    seek('')
    clear((n) => n + 1)
  }, [!sort])
  const live = sorts[0]!.rules
  const broken = live.filter(({ kind }) => kind === 'open').length
  const type = (e: Event) => {
    seek((e.target as HTMLInputElement).value)
    if (!sort) location.replace(to_part(every_rule))
  }
  const top = is_grouped ? 'Actions' : found?.books.length ? 'Books' : 'Promises'
  if (narrow && !sort && entry) return <><Head title={entry.name} back={entry.action || top} to={is_grouped ? to_part(`${under}${entry.action}`) : to_view('invariants')} crowd={false} /><div class="grid"><div class="full"><Book entry={entry} narrow before={before} after={after} /></div></div></>
  if (narrow && !sort && is_grouped && action) return <><Head title={action.name || no_action} back={top} to={to_view('invariants')} bugs={action.bugs ? many(action.bugs, 'open bug') : ''} crowd={false} /><div class="grid"><div class="full"><Index entries={action.entries} chosen="" /></div></div></>
  return (
    <>
      <Head title="Invariants" bugs={broken && size < 1100 ? `${broken} broken` : ''}>
        {size >= 1100 && live.length > 0 && <Counts rules={live} />}
      </Head>
      <div class="grid reader" data-plain={is_grouped ? undefined : ''}>
        {found === undefined && <div class="full"><div class="wait" /></div>}
        {found === null && <div class="full"><Unread /></div>}
        {found && !found.rules.length && <div class="full"><Empty title="No rule yet" body="" /></div>}
        {found && found.rules.length > 0 && <>
          <div class="full ways">
            <Choice options={[top, 'Rules']} hrefs={[to_view('invariants'), to_part(every_rule)]} value={sort ? 'Rules' : top} counts={[is_grouped ? actions.length : entries.length, live.length]} />
            <div class="seek" onInput={type}><Field key={clears} value={find} hint="Find a rule" /></div>
          </div>
          {sort ? <>
            <div class="rail"><Sorts sorts={sorts} chosen={sort.id} fit={fit} /></div>
            <div class="pane"><More count={found.more} one="rule" /><RuleList sort={{ ...sort, rules: sort.rules.filter(fit) }} entries={entries} find={wanted.join(' ')} first={narrow ? rules_first_narrow : rules_first} /></div>
          </> : <>
            {is_grouped && <div class="rail"><Actions actions={actions} chosen={narrow ? '-' : action?.name ?? ''} /></div>}
            {(!narrow || !is_grouped) && <div class="shelf"><Index entries={action?.entries ?? []} chosen={entry?.id ?? ''} /></div>}
            {!narrow && entry && <div class="pane" key={entry.id}><Book entry={entry} narrow={false} before={before} after={after} /></div>}
          </>}
        </>}
      </div>
    </>
  )
}
