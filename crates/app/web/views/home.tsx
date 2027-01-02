import { useMemo, useState } from 'preact/hooks'
import { areas_by, mood_of, risky, shown_of, solid, worst_of } from '../care'
import type { Facts } from '../facts'
import { base, gap, is_lost, many, money, span, tries } from '../facts'
import type { Point } from '../focus'
import { Crowd, Moving, workers_of } from '../crew'
import { doing, points_of } from '../focus'
import { bugs_by, reading_by, rules_by, severities, severity_names, severity_of, stands_of } from '../health'
import { use_rules } from '../known'
import { to_inside, to_view } from '../links'
import { Agent, Band, Columns, Empty, Face, Field, Figure, Focus, Names, Panel, Row, State, Strip, Tally, Words } from '../parts'
import { Probe } from '../probe'
import { minute_ms } from '../store'
import { Ground, Wide } from '../whole'
import { Marks } from './inside'
import { Doors } from './measures'
import { Models } from './models'
import { FileRow, OpenPiles, OpenRows } from './shared'
import { use_tabs } from '../tabbed'
import { use_woken } from '../woken'

const day = 86_400_000
const rows_shown = 5
const ends_shown = 5
const narrow_shown = 3
const found_shown = 7
const minute_of = (ms: number) => Math.floor(ms / minute_ms)
type Bugs = ReturnType<typeof bugs_by>

function Proof({ point: { sides, bugs } }: { point: Point }) {
  if (sides.length) return <div class="list">{sides.map(([title, note], k) => <Row key={title} title={title} note={note} end={<span />} last={k === sides.length - 1} />)}</div>
  return bugs.length ? <Names names={bugs.slice(0, 7).map((b) => b.title)} tone="good" more={bugs.length > 7 ? `and ${bugs.length - 7} more` : ''} /> : null
}

function Counts({ bugs, lost }: { bugs: Bugs; lost: boolean }) {
  const said = (n: number) => (lost ? '?' : n.toLocaleString('en-GB'))
  return (
    <div class="band counts">
      <Band tone="stone">
        <div class="named">
          <div class="name">
            <a class="plain" href={to_view('bugs/open')}><Words kind="vast">{said(bugs.open.length)}</Words><Words kind="title">Proven bugs open</Words></a>
            <a class="plain" href={to_view('bugs/claimed')}><Words kind="hero">{said(bugs.claims.length)}</Words><State kind="claimed" word="Not yet proven" /></a>
          </div>
          <div class="days">
            {severities.map((each) => <Tally key={each} kind={each} name={severity_names[each]} value={said(bugs.open.filter((b) => severity_of(b.severity) === each).length)} note="" />)}
          </div>
          <Crowd />
        </div>
      </Band>
    </div>
  )
}

function OverDays({ days }: { days: Bugs['days'] }) {
  const columns = days.map((d) => ({ name: d.name, parts: [...severities.map((each) => ({ tone: each as string, value: d.open.filter((b) => severity_of(b.severity) === each).length })), { tone: 'claimed', value: d.claimed }] }))
  const said = (at: number) => (days[at] ? `${days[at].name}: ${days[at].open.length} proven, ${days[at].claimed} not yet proven` : 'Open by day')
  return <Probe count={days.length}>{(at) => <Columns at={at} height={170} caption={said(at)} columns={columns} />}</Probe>
}

function Read({ facts, now }: { facts: Facts; now: number }) {
  const days = useMemo(() => reading_by(facts, now), [facts, minute_of(now)])
  const columns = days.map((d) => ({ name: d.name, parts: [{ tone: 'good', value: d.checked }, { tone: 'changed', value: d.changed }, { tone: 'bare', value: d.bare }] }))
  return (
    <Panel bare title="" note="">
      <Figure hero value={facts.files.length ? `${Math.round(days.at(-1)!.checked)}%` : '?'} label="Code read" />
      <Probe count={days.length}>{(at) => <Columns percent last="Now" at={at} height={72} columns={columns} names={[{ name: 'Read', tone: 'good', above: true }, { name: 'Changed', tone: 'changed' }, { name: 'Never', tone: 'bare' }]} />}</Probe>
    </Panel>
  )
}

function Fixed({ bugs }: { bugs: Bugs }) {
  const columns = bugs.days.map((d) => ({ name: d.name, parts: [{ tone: 'bug', value: d.proved }, { tone: 'fixed', value: d.fixed }] }))
  return (
    <Panel bare title="" note="">
      <Figure hero value={bugs.fixed.toLocaleString('en-GB')} label={`Bugs fixed, of ${(bugs.fixed + bugs.open.length).toLocaleString('en-GB')} proven`} href={to_view('bugs/fixed')} />
      <Probe count={columns.length}>{(at) => <Columns beside last="Today" at={at} height={72} columns={columns} names={[{ name: 'Proven', tone: 'bug' }, { name: 'Fixed', tone: 'fixed' }]} />}</Probe>
    </Panel>
  )
}

function Rules({ facts, now }: { facts: Facts; now: number }) {
  const found = use_rules(facts)
  const days = useMemo(() => rules_by(found?.rules ?? [], facts, now), [found, facts, minute_of(now)])
  const { all, broken, held } = days.at(-1)!
  const columns = days.map((d) => ({ name: d.name, parts: [{ tone: 'bug', value: d.broken }, { tone: 'fixed', value: d.fixed }, { tone: 'good', value: d.held }, { tone: 'bare', value: d.bare }] }))
  const names = [{ name: 'Broken', tone: 'bug', above: true }, { name: 'Bug fixed', tone: 'fixed' }, ...(held ? [{ name: 'No break found', tone: 'good' }] : []), { name: 'Not checked', tone: 'bare' }]
  return (
    <Panel bare title="" note="">
      <Figure hero value={found ? broken.toLocaleString('en-GB') : '?'} label={`Rules broken, of ${all.toLocaleString('en-GB')}`} href={to_view('invariants')} />
      <Probe count={days.length}>{(at) => <Columns last="Now" at={at} height={72} columns={columns} names={names} />}</Probe>
    </Panel>
  )
}

function Small({ facts, bugs, now }: { facts: Facts; bugs: Bugs; now: number }) {
  const { check } = facts.yard
  const back = facts.bugs.filter((b) => b.runs.some((r) => r.end.said === gap)).length
  return (
    <div class="figures">
      {check && <Figure value={check.failing.toLocaleString('en-GB')} label="Failing tests" />}
      <Figure value={back.toLocaleString('en-GB')} label="Fixes that came back" href={to_view('bugs/fixed')} />
      {bugs.open.length > 0 && <Figure value={span(now - bugs.oldest_ms)} label="Oldest open bug" />}
      <Figure value={facts.files.reduce((sum, f) => sum + f.lines, 0).toLocaleString('en-GB')} label={'Lines of code'} href={to_inside('more', 'growth')} />
    </div>
  )
}

function Itself({ facts, now }: { facts: Facts; now: number }) {
  const from = now - day
  const usd = facts.every.flatMap(tries).filter((s) => s.started_ms > from).reduce((sum, s) => sum + s.usd, 0)
  const { kind, word, note } = doing(facts, now)
  const spent = is_lost(facts.yard) || usd === 0 ? '' : `${money(usd)} in 24 hours`
  return (
    <div class="told">
      <Agent size={44} mood={kind === 'working' ? 'awake' : 'asleep'} />
      <div><Words kind="title">Symbiote</Words><Words kind="small" tone="quiet">{[kind === 'working' ? '' : `${word}. ${note}`, spent].filter(Boolean).join(' ')}</Words></div>
    </div>
  )
}

function Code({ facts, now, size }: { facts: Facts; now: number; size: number }) {
  const [find, seek] = useState('')
  const shown = useMemo(() => shown_of(facts, now), [facts, minute_of(now)])
  const areas = useMemo(() => areas_by(facts, shown), [shown])
  const workers = useMemo(() => workers_of(facts), [facts])
  const wanted = find.trim().toLowerCase()
  const found = wanted ? risky(shown.filter(({ file }) => file.path.toLowerCase().includes(wanted))).slice(0, found_shown) : []
  const press = (e: MouseEvent) => {
    const at = e.target as Element
    const file = at.closest('[data-file]')?.getAttribute('data-file')
    const area = at.closest('[data-area]')?.getAttribute('data-area') ?? facts.by_path.get(file ?? '')?.area
    if (file && size >= 700) location.hash = to_inside('file', file)
    else if (area) location.hash = to_inside('area', area)
  }
  if (!facts.files.length) return <div class="full"><Empty title="Reading the code" body="" mood="awake" /></div>
  return (
    <>
      <div class="full title">
        <div><Words kind="title">The code</Words></div>
        <div class="find" onInput={(e) => seek((e.target as HTMLInputElement).value)}><Field hint={`Find one of ${many(facts.files.length, 'file')}`} /></div>
      </div>
      <div class="wide">
        <div class="tiles" onClick={press}><Moving facts={facts} small={size < 1000} workers={workers}><Wide>{(wide) => <Ground facts={facts} shown={shown} worst={worst_of(shown)?.file.path ?? ''} wide={wide} tall={wide < 500 ? 420 : 480} />}</Wide></Moving></div>
        <Marks />
      </div>
      <div class="side areas-care">
        {wanted ? (
          <div class="list">{found.map((each, k) => <Row key={each.file.path} href={to_inside('file', each.file.path)} lead={<Face mood={mood_of(each)} size={28} />} title={base(each.file.path)} note="" end={<span />} last={k === found.length - 1} />)}{found.length === 0 && <Empty title="No file has that name" body="" />}</div>
        ) : areas.map(({ name, mood, open, said, parts }, k) => (
          <a key={name} class="care" data-press="" href={to_inside('area', name)}>
            <Face mood={mood} size={44} seed={k} />
            <span><span class="ends"><Words firm>{name}</Words>{open > 0 && <Words firm tone="bug">{String(open)}</Words>}</span>{!open && <Words kind="small" tone="quiet">{said}</Words>}<Strip parts={parts} tall={8} /></span>
          </a>
        ))}
      </div>
    </>
  )
}

function Ends({ facts, now, most }: { facts: Facts; now: number; most: number }) {
  const shown = useMemo(() => shown_of(facts, now), [facts, minute_of(now)])
  const good = solid(shown)
  const bad = risky(shown)
  if (!bad.length) return null
  return (
    <>
      <div class="half">
        <Panel bare title="Most likely to break" note="">
          <div class="list">{bad.slice(0, most).map((each, k) => <FileRow key={each.file.path} file={each.file} last={k === most - 1} />)}</div>
          <a class="link" href={to_inside('more', 'files')}><Words kind="small" firm>Every file</Words></a>
        </Panel>
      </div>
      <div class="half">
        <Panel bare title="Holding up best" note="">
          {good.length ? <div class="list">{good.slice(0, most).map((each, k) => <Row key={each.file.path} href={to_inside('file', each.file.path)} lead={<Face mood="good" size={28} seed={k} />} title={base(each.file.path)} note="" end={<Words kind="small" firm tone="good">{`${each.file.checks} reads`}</Words>} last={k === Math.min(good.length, most) - 1} />)}</div> : <Empty title="None yet" body="" />}
        </Panel>
      </div>
    </>
  )
}

export function Home({ facts, now, size }: { facts: Facts; now: number; size: number }) {
  const bugs = useMemo(() => bugs_by(facts, now), [facts, minute_of(now)])
  const lost = is_lost(facts.yard)
  const points = points_of(facts)
  const stands = use_woken(facts, now, () => stands_of(facts, bugs, now), [bugs])
  const narrow = size < 700
  const shown = stands.filter((bug) => bug.is_proven).slice(0, narrow ? narrow_shown : rows_shown)
  const { tabs, shows } = use_tabs('home', ['Code', ...(points.length ? ['For you'] : []), 'Bugs', 'Health'], narrow && !lost)
  return (
    <>
      <Counts bugs={bugs} lost={lost} />
      <div class="grid health">
        {!lost && <>
          {tabs}
          {shows('Code') && <Code facts={facts} now={now} size={size} />}
          {points.length > 0 && shows('For you') && (
            <div class="full ruled opens">
              <Panel bare title="Waiting for you" note="">
                <div>{points.map((point, k) => <Focus key={point.title + point.quote} number={k + 1} tone={point.tone} title={point.title} quote={point.quote} note="" act={point.act} href={point.href} first={k === 0}><Proof point={point} /></Focus>)}</div>
              </Panel>
            </div>
          )}
          {shows('Health') && <Ends facts={facts} now={now} most={narrow ? narrow_shown : ends_shown} />}
          {stands.length > 0 && shows('Bugs') && <div class="full ruled opens"><OpenPiles facts={facts} stands={stands} now={now}>{severities.map((each) => <State key={each} kind={each} />)}<State kind="claimed" /></OpenPiles></div>}
          {shows('Bugs') && <div class="side"><OverDays days={bugs.days} /></div>}
          {shown.length > 0 && shows('Bugs') && (
            <div class="wide">
              <Panel bare title="Proven bugs" note="">
                <OpenRows bugs={shown} facts={facts} now={now} />
                {bugs.open.length > shown.length && <a class="link" href={to_view('bugs/open')}><Words kind="small" firm>All bugs</Words></a>}
              </Panel>
            </div>
          )}
          {shows('Health') && <div class="fact"><Read facts={facts} now={now} /></div>}
          {shows('Bugs') && <div class="fact"><Fixed bugs={bugs} /></div>}
          {shows('Health') && <div class="fact"><Rules facts={facts} now={now} /></div>}
          {shows('Health') && <div class="full ruled"><Small facts={facts} bugs={bugs} now={now} /></div>}
        </>}
        {shows('Health') && <div class="full ruled opens">
          <Itself facts={facts} now={now} />
          {!lost && <Doors facts={facts} now={now} />}
          {!lost && <Models facts={facts} now={now} narrow={narrow} />}
        </div>}
      </div>
    </>
  )
}
