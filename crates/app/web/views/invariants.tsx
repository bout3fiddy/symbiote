import { useEffect, useMemo, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { ago, base, disagree, is_lost, known_as, many } from '../facts'
import { Crew } from '../crew'
import { Head } from '../head'
import type { Flaw, Kind, Rule } from '../invariants'
import { blocks_of, bugs_at, held_by, is_undecided, kinds, line_of, looked, read_of, reason_of, rules_of, said_of, sources_of, take, touched, twins_of, want, words, tested_as } from '../invariants'
import { to_area, to_file, to_inside, to_invariant, to_run, to_view } from '../links'
import { Area, Choice, Code, Empty, Field, Key, Panel, Row, State, Tally, Words } from '../parts'
import type { Behaviour, Line, RuleBook, Taken } from '../store'
import { ask } from '../store'
import { short } from '../text'
import { Whole, Wide } from '../whole'
import { BookRows } from './books'
import { BugRows } from './shared'
import { use_tabs } from '../tabbed'

type Found = { behaviours: Behaviour[]; rules: Rule[] }
type Known = Found & { promises: Map<number | null, Behaviour>; more: number; more_behaviours: number; books: RuleBook[]; unfiled: number }

export function use_rules(facts: Facts): Known | null | undefined {
  const { project, boot, invariants } = facts.yard
  const [, turn] = useState(0)
  useEffect(() => {
    const at = `${boot} ${invariants}`
    want(project, at)
    void ask<Line>(`/api/invariants?project=${encodeURIComponent(project)}`).catch(() => null).then((line) => take(project, at, line) && turn((n) => n + 1))
  }, [project, boot, invariants])
  const line = is_lost(facts.yard) ? null : line_of(project)
  return useMemo(() => line && { ...rules_of({ ...line, invariants: line.invariants.map((r) => (r.behaviour === 0 ? { ...r, words: short(r.words, 160) } : r)) }, facts), books: line.books ?? [], unfiled: line.unfiled ?? 0, more: line.invariants_total - line.invariants.length, more_behaviours: line.behaviours_total - line.behaviours.length }, [line, facts])
}

export const Unread = () => <Empty title="The rules cannot be read" body="Symbiote tries again by itself." />

export const More = ({ count, one }: { count: number; one: string }) => (count > 0 ? <Words kind="small" tone="quiet">{`${many(count, `more ${one}`)} not shown. The open ones come first.`}</Words> : null)

export function List<T>({ items, first, row, stacked = false }: { items: T[]; first: number; stacked?: boolean; row: (item: T, last: boolean) => JSX.Element }) {
  const [more, grow] = useState(first)
  return (
    <>
      <div class={stacked ? 'list stacked' : 'list'}>{items.slice(0, more).map((item, k) => row(item, k === Math.min(more, items.length) - 1))}</div>
      {items.length > more && <button class="more" onClick={() => grow(more + 12)}><Words kind="small" firm>{`Show more of ${items.length}`}</Words></button>}
    </>
  )
}

const plain_most = 100

export const RuleRows = ({ rules, note, plain = false, first = 8 }: { rules: Rule[]; note: (rule: Rule) => string; plain?: boolean; first?: number }) =>
  <List stacked={!plain} items={rules} first={first} row={(r, last) => <Row key={r.id} href={to_inside('rule', r.id)} title={plain ? short(r.words, plain_most) : r.words} note={plain ? short(note(r), plain_most) : note(r)} end={plain ? <span /> : <State kind={r.kind} word={r.said} />} last={last} />} />

function FileRows({ rule }: { rule: Rule }) {
  const paths = rule.files.map((f) => f.path)
  return <List items={rule.files} first={6} row={(f, last) => <Row key={f.path} href={to_file(f.path)} title={known_as(f.path, paths)} note={f.why} end={bugs_at(f.path, rule) ? <State kind="open" word={many(bugs_at(f.path, rule), 'bug')} /> : <span />} last={last} />} />
}

const present = (rules: Rule[]) => kinds.filter((kind) => !['working', 'quiet'].includes(kind) || rules.some((r) => r.kind === kind))

function Counts({ rules }: { rules: Rule[] }) {
  const count = (kind: Kind) => rules.filter((r) => r.kind === kind).length
  const partly = rules.filter((r) => r.kind === 'bare' && r.files_begun).length
  const notes: [Kind, string][] = [
    ['open', count('open') ? 'a test shows each one' : 'no test shows one'],
    ['working', 'right now'],
    ['bare', partly ? `${partly} of them partly` : `${Math.round((100 * count('bare')) / rules.length)}% of them all`],
    ['checked', `and ${count('fixed')} with a bug fixed`],
  ]
  return <div class="days">{notes.map(([kind, note]) => <Tally key={kind} value={count(kind).toLocaleString('en-GB')} name={words[kind]} note={note} />)}</div>
}

const closed = 'Closed rules'

function Behaviours({ title, behaviours, rules, whole, narrow }: Found & { title: string; whole: boolean; narrow: boolean }) {
  const [kind, turn] = useState<Kind | ''>(title === closed ? 'quiet' : '')
  const [find, seek] = useState('')
  const wanted = find.trim().toLowerCase()
  const fits = (r: Rule) => (kind ? r.kind === kind : wanted || r.kind !== 'quiet') && [r.words, r.behaviour?.words ?? '', ...r.files.map((f) => f.path)].some((text) => text.toLowerCase().includes(wanted))
  const groups = new Map<Behaviour | null, Rule[]>()
  for (const rule of rules) if (fits(rule)) groups.set(rule.behaviour, [...(groups.get(rule.behaviour) ?? []), rule])
  const bare = whole && !kind && !wanted ? behaviours.filter((b) => b.invariants === 0) : []
  const listed = [...groups, ...bare.map((b): [Behaviour | null, Rule[]] => [b, []])]
  const shown = present(rules)
  return (
    <Panel title={title} note={title === 'Behaviours' ? 'What the project promises. Each block is one rule that keeps it.' : title === closed ? 'Symbiote no longer checks these.' : 'Rules that keep none of the promises above, by where they come from.'}>
      <div onInput={(e) => seek((e.target as HTMLInputElement).value)}><Field hint="Find a behaviour, a rule or a file" /></div>
      <div onClick={(e) => {
        const name = (e.target as Element).closest('a')?.getAttribute('layer-name')
        if (name) turn(kinds.find((each) => words[each] === name) ?? '')
      }}><Choice options={['All', ...shown.map((each) => words[each])]} value={kind ? words[kind] : 'All'} hrefs={[]} counts={[rules.filter((r) => r.kind !== 'quiet').length, ...shown.map((each) => rules.filter((r) => r.kind === each).length)]} /></div>
      <List key={`${kind} ${wanted}`} items={listed} first={narrow ? 5 : 8} row={([behaviour, own], last) => (
        <Row
          key={behaviour?.id ?? 0} href={own[0] ? to_invariant(own[0].id) : ''} title={behaviour?.words ?? 'Added on their own'} last={last}
          note={own.length ? `${many(own.length, behaviour?.id === 0 ? 'report' : 'rule')}, ${touched(own)}` : 'No rule yet'}
          lead={<Area small named={false} name="" bugs={0} files={blocks_of(own)} wide={narrow ? 56 : 120} tall={44} />}
          end={own[0] && !narrow ? <State kind={own[0].kind} word={said_of(own)} /> : <span />}
        />
      )} />
      {listed.length === 0 && <Empty title="None here" body="Try another word or another list." />}
    </Panel>
  )
}

function Map_of({ facts, rules, area, narrow }: { facts: Facts; rules: Rule[]; area: string; narrow: boolean }) {
  const held = useMemo(() => held_by(rules, facts), [rules, facts])
  const workers = useMemo(() => rules.filter((r) => r.kind === 'working').map((r) => ({ id: r.id, file: String(r.id), does: 'Check', said: r.words, href: to_invariant(r.id) })), [rules])
  const loose = rules.filter((r) => !r.area)
  const placed = loose.length < rules.length
  const pick = (e: MouseEvent) => {
    const at = e.target as Element
    const id = at.closest('[data-file]')?.getAttribute('data-file') ?? ''
    const name = at.closest('[data-area]')?.getAttribute('data-area') ?? rules.find((r) => String(r.id) === id)?.area ?? ''
    const known = facts.areas.includes(name)
    if (narrow && !area && known) location.hash = to_area('invariants', name)
    else if (id) location.hash = to_inside('rule', id)
    else if (known && name !== area) location.hash = to_area('invariants', name)
  }
  return (
    <div class="map">
      <div class="tiles" onClick={pick}><Crew small workers={workers}><Wide>{(wide) => area ? <Area named={false} name={area} bugs={0} files={held.get(area)!.files} wide={wide} tall={narrow ? 380 : 560} /> : (
        <>
          {placed && <Whole facts={facts} held={held} wide={wide} />}
          {loose.length > 0 && <Area name={loose.some((r) => r.files_total) ? 'Not in one area' : 'No files yet'} bugs={0} files={blocks_of(loose)} wide={wide} tall={placed ? 110 : 380} />}
        </>
      )}</Wide></Crew></div>
      <div class="under"><Key>{present(rules).map((kind) => <State key={kind} kind={kind} word={words[kind]} />)}</Key>{!narrow && <Words kind="small" tone="quiet">Each block is a rule. The bigger it is, the worse if it breaks.</Words>}</div>
    </div>
  )
}

export function Invariants({ facts, area: asked, size }: { facts: Facts; area: string; size: number }) {
  const found = use_rules(facts)
  const { behaviours, rules: every, more, more_behaviours, books } = found ?? { behaviours: [], rules: [], more: 0, more_behaviours: 0, books: [] }
  const rules = every.filter((r) => r.kind !== 'quiet' && r.behaviour?.id !== 0)
  const area = facts.areas.includes(asked) ? asked : ''
  const filed = new Set(books.map((book) => book.id))
  const loose = every.filter((r) => !filed.has(r.id) && !filed.has(r.book ?? 0))
  const is_all_filed = books.length > 0 && loose.length > 0 && loose.every((r) => r.kind === 'quiet')
  const inside = rules.filter((r) => !area || r.area === area)
  const broken = inside.filter((r) => r.kind === 'open')
  const undecided = inside.filter(is_undecided)
  const seen = inside.filter((r) => !['bare', 'working'].includes(r.kind)).length
  const none = found && !behaviours.length && !every.length
  const counted = size >= 1100 && inside.length > 0
  const narrow = size < 700
  const { tabs, shows } = use_tabs('rules', ['Overview', 'Books', ...(loose.length ? ['In no book'] : [])], narrow && !area && books.length > 0)
  const drawn = rules.length > 0 && facts.stations.length > 0
  const map = drawn && <Map_of key="map" facts={facts} rules={rules} area={area} narrow={size < 700} />
  const beside = drawn && (
    <div key="beside" class="beside">
      <Panel bare title="Broken now" note={broken.length ? 'A failing test shows each one. The worst is first.' : ''}>
        {broken.length ? <RuleRows plain first={size < 1000 ? 3 : 5} rules={broken} note={(r) => r.flaws.find((f) => f.kind === 'open')!.words} /> : <Empty title="No known break" body="A rule shows here once a test proves that it can fail." />}
      </Panel>
      {undecided.length > 0 && <Panel bare title="A person has to decide" note="Symbiote leaves these alone until then."><RuleRows plain rules={undecided} note={(r) => r.said} /></Panel>}
    </div>
  )
  return (
    <>
      <Head title={area || 'Rules'} back={area ? 'Rules' : 'Now'} to={to_view(area ? 'invariants' : 'now')} note={inside.length ? `${many(inside.length, 'rule')} that must always hold${counted ? '' : `, ${Math.round((100 * seen) / inside.length)}% looked at`}` : 'What must always hold'} bugs={broken.length && !counted ? `${broken.length} broken now` : ''}>
        {counted && <Counts rules={inside} />}
      </Head>
      <div class="grid">
        <div class="full">
          {found === undefined && <div class="wait" />}
          {found === null && <Unread />}
          {none && <Empty title="No invariant yet" body="They show here once Symbiote has read what the project promises." />}
          <More count={more} one="rule" />
          <More count={more_behaviours} one="behaviour" />
        </div>
        {tabs}
        {shows('Overview') && (size < 1000 ? [beside, map] : [map, beside])}
        {!area && books.length > 0 && shows('Books') && <div class="full"><Panel title="In a book" note="Each book is one promise, with the rules that keep it."><BookRows books={books} rules={rules} first={narrow ? 6 : 8} /></Panel></div>}
        {(area || !books.length ? behaviours.length + every.length : loose.length) > 0 && shows('In no book') && <div class="full"><Behaviours key={String(is_all_filed)} title={area || !books.length ? 'Behaviours' : is_all_filed ? closed : 'In no book yet'} behaviours={behaviours} rules={area ? every.filter((r) => r.area === area) : loose} whole={!area} narrow={size < 700} /></div>}
      </div>
    </>
  )
}

function Flaws({ flaws, now }: { flaws: Flaw[]; now: number }) {
  const known = [...new Set(flaws.flatMap((f) => f.known ?? []))]
  return (
    <>
      {known.length > 0 && <BugRows bugs={known} now={now} area_of={() => ''} />}
      {flaws.filter((f) => !f.known).map((f) => <Row key={f.id} last href={f.run ? to_run(f.run) : ''} title={f.words} note="" end={<State kind={f.kind} word={f.kind === 'working' ? tested_as([f]) : f.kind === 'bare' ? disagree : ''} />} />)}
    </>
  )
}

const looks: Record<string, string> = { waiting: 'Waits for its turn', taken: 'Being checked', no_finding: 'No break found', written: 'Suspected a bug', refuted: 'Its suspicions were wrong', unproven: 'No test showed what it suspected', duplicate: 'Found what is known already', declined: 'A second model called the rule wrong', disputed: disagree, interrupted: 'Cut off', stale: 'Left out, the text or the files have changed' }

function answers_of({ id, words, flaws }: Rule) {
  const quoted = (text: string) => `'${text.replaceAll("'", "'\\''")}'`
  const flaw = flaws.find((f) => f.outcome === 'disputed')
  const right = flaw ? `symbiote bug ${quoted(flaw.words)} PROJECT --parent ${id}` : `symbiote add invariant ${quoted(words)} PROJECT`
  const line = (text: string, tone = '') => ({ n: null, text, tone })
  return [line('If the rule is right (PROJECT is the path or URL Symbiote is attached to)', 'file'), line(right), line('If the rule is wrong', 'file'), line(`symbiote refuse ${id} PROJECT ${flaw ? '--source-is-wrong ' : ''}--because 'Why it is wrong'`)]
}

export function InvariantView({ facts, id, now, size }: { facts: Facts; id: number; now: number; size: number }) {
  const found = use_rules(facts)
  const rule = found?.rules.find((r) => r.id === id)
  if (found === undefined) return <div class="grid"><div class="full"><div class="wait" /></div></div>
  if (found === null) return <Unread />
  if (!rule) return <Empty title="That rule is not here" body="It may have been taken out since." />
  const { behaviour, flaws, others, files, files_total, formula } = rule
  const rest = files_total - files.length
  const ran = (look: Taken) => facts.yard.runs.get(look.run ?? 0)
  const last = rule.looks[0]
  const undecided = is_undecided(rule)
  const wrong = undecided || flaws.some((f) => f.misread) ? null : rule.wrong
  const kin = found.rules.filter((r) => r.behaviour === behaviour && r !== rule)
  const checked = last && looked(last) ? ran(last)?.finished_ms : null
  const partly = rule.kind === 'bare' && rule.files_begun > rule.files_seen
  const read = (rule.kind === 'checked' || partly) && last?.files === files_total ? read_of(last) : ''
  const again = rule.kind === 'bare' && !undecided && rule.looks.some(looked)
  const map = (
    <div key="map" class="map">
      <div class="tiles" onClick={(e) => {
        const path = (e.target as Element).closest('[data-file]')?.getAttribute('data-file')
        if (path) location.hash = to_file(path)
      }}><Wide>{(wide) => <Whole facts={facts} wide={wide} lit={rest ? [] : files.length ? files.map((f) => f.path) : ['']} />}</Wide></div>
    </div>
  )
  const beside = (
    <div key="beside" class="beside">
      {undecided && <Panel bare title="A person has to decide" note={short(reason_of(rule), 600)}><Code says={[]} lines={answers_of(rule)} /></Panel>}
      {flaws.length > 0 && <Panel bare title="Bugs found for it" note="">
        <Flaws flaws={flaws} now={now} />
        <More count={rule.bugs_total - flaws.length} one="bug" />
      </Panel>}
      {(files.length > 0 || !rule.is_dropped) && <Panel bare title="Files it touches" note={files.length > 1 && !rest ? 'The likeliest place for a bug is first.' : ''}>
        {files.length ? <FileRows key={id} rule={rule} /> : <Empty title="No files yet" body={rule.outcome === 'no_finding' ? 'Symbiote found no file that decides this.' : 'Symbiote still has to find where this is decided.'} />}
        <More count={rest} one="file" />
      </Panel>}
      {others.length > 0 && <Panel bare title="Also found in these files" note="Breaks another promise, not this one."><Flaws flaws={others} now={now} /></Panel>}
    </div>
  )
  return (
    <>
      <Head title={rule.words} back={rule.area || 'Rules'} to={to_area('invariants', rule.area)} live={rule.kind === 'working'} note={[...(rule.kind === 'open' ? [] : [rule.said]), ...(again && rule.files_seen || rule.is_dropped && !files_total ? [] : [read || many(files_total, 'file')]), ...(checked ? [`looked at ${ago(checked, now)}`] : [])].join(', ')} bugs={rule.kind === 'open' ? rule.said : ''} />
      <div class="grid">
        {size < 1000 ? [beside, map] : [map, beside]}
        <div class="half">
          <Panel title="Checks" note={partly ? 'No check is known to have read every file.' : again ? 'The files as they are now still have to be checked.' : last ? 'Newest first. Finding no break does not prove that there is none.' : ''}>
            {!last && !wrong ? <Empty title={rule.is_dropped ? 'Never checked' : 'No check yet'} body={rule.is_dropped ? 'It was closed before anybody tried to break it.' : 'Nobody has tried to break it yet.'} /> : <div class="list">{wrong && <Row title="The rule was called wrong" note={short(wrong, 420)} end={<span />} last={!last} />}{rule.looks.slice(0, 12).map((look, k) => {
              const run = ran(look)
              const why = flaws.find((f) => f.look === look.id)?.misread
              const is_open = look.outcome === 'disputed'
              return <Row key={k} href={run ? to_run(run.id) : ''} title={looks[why && !is_open ? 'declined' : look.outcome ?? look.state] ?? 'Ended early'} note={why ? is_open ? why.replaceAll(' | ', ' ') : short(why, 420) : read_of(look)} end={<Words kind="small" tone="quiet">{run ? ago(run.finished_ms ?? run.started_ms, now) : ''}</Words>} last={k === Math.min(12, rule.looks.length) - 1} />
            })}</div>}
            {rule.looks_total > 12 && <Words kind="small" tone="quiet">{`${many(rule.looks_total - 12, 'earlier check')} not shown.`}</Words>}
          </Panel>
          <Panel title="Where it comes from" note="">
            <div class="list">
              {sources_of(rule).map(([title, note]) => <Row key={note} title={title} note={note} end={<span />} />)}
              {formula && <Row title={formula.name} note={`The same as a formula, in ${formula.file}`} end={<span />} />}
              {twins_of(rule, found.rules).map((r) => <Row key={r.id} href={to_invariant(r.id)} title={r.words} note={`Read from the same formula ${r.id < id ? 'before' : 'later'}`} end={<State kind={r.kind} word={r.said} />} />)}
              <Row last title={base(rule.added_by)} note={`Wrote it down ${ago(rule.added_ms, now)}`} end={<span />} />
            </div>
          </Panel>
        </div>
        <div class="half">
          <Panel title={behaviour?.words ?? 'Added on its own'} note={behaviour?.id === 0 ? 'Bugs somebody reported. Symbiote looks for each in the files it may be in.' : behaviour ? 'What it belongs to, and what else must hold for that.' : 'No behaviour stands above it.'}>
            {kin.length ? <RuleRows rules={kin} note={(r) => (r.files_total ? touched([r]) : r.is_dropped ? '' : 'No files yet')} /> : <Empty title="Nothing else" body="It is the only one here so far." />}
          </Panel>
        </div>
      </div>
    </>
  )
}
