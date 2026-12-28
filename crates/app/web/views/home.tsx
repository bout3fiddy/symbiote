import { useMemo } from 'preact/hooks'
import type { Facts } from '../facts'
import { gap, is_lost, money, span, tries } from '../facts'
import type { Point } from '../focus'
import { Crew, Crowd, workers_of } from '../crew'
import { doing, points_of } from '../focus'
import { bugs_by, reading_by, repairs_by, rules_by, severities, severity_names, severity_of, stands_of } from '../health'
import { to_view } from '../links'
import { Agent, Band, Columns, Empty, Figure, Focus, Key, Names, Panel, Row, State, Tally, Trends, Words } from '../parts'
import { Probe } from '../probe'
import { minute_ms } from '../store'
import { Ground, Wide } from '../whole'
import { use_rules } from './invariants'
import { OpenRows, Stands } from './shared'

const day = 86_400_000
const rows_shown = 6
const cents_goal = 10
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
            {severities.map((each) => <Tally key={each} kind={each} name={severity_names[each]} value={said(bugs.open.filter((b) => severity_of(b.severity) === each).length)} note={`${said(bugs.claims.filter((c) => c.severity === each).length)} not proven`} />)}
          </div>
          <Crowd />
        </div>
      </Band>
    </div>
  )
}

function OverDays({ days }: { days: Bugs['days'] }) {
  const columns = days.map((d) => ({ name: d.name, parts: [...severities.map((each) => ({ tone: each as string, value: d.open.filter((b) => severity_of(b.severity) === each).length })), { tone: 'claimed', value: d.claimed }] }))
  const said = (at: number) => (days[at] ? `${days[at].name}: ${days[at].open.length} proven, ${days[at].claimed} not yet proven` : 'Open at the end of each day')
  return <Probe count={days.length}>{(at) => <Columns at={at} height={170} caption={said(at)} columns={columns} />}</Probe>
}

function Read({ facts, now }: { facts: Facts; now: number }) {
  const days = useMemo(() => reading_by(facts, now), [facts, minute_of(now)])
  const columns = days.map((d) => ({ name: d.name, parts: [{ tone: 'good', value: d.checked }, { tone: 'changed', value: d.changed }, { tone: 'bare', value: d.bare }] }))
  return (
    <Panel bare title="" note="">
      <Figure hero value={facts.files.length ? `${Math.round(days.at(-1)!.checked)}%` : '?'} label="Code read since last change" href={to_view('code')} />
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
      {check && <Figure value={check.failing.toLocaleString('en-GB')} label="Failing tests, last run" />}
      <Figure value={back.toLocaleString('en-GB')} label="Fixes that came back" href={to_view('bugs/fixed')} />
      {bugs.open.length > 0 && <Figure value={span(now - bugs.oldest_ms)} label="Oldest open bug" />}
      <Figure value={facts.files.reduce((sum, f) => sum + f.lines, 0).toLocaleString('en-GB')} label={`Lines of code, ${facts.files.length.toLocaleString('en-GB')} files`} href={to_view('code')} />
    </div>
  )
}

function Repairs({ facts, now }: { facts: Facts; now: number }) {
  const { days, last } = useMemo(() => repairs_by(facts, now), [facts, minute_of(now)])
  const cents = (each: typeof last) => (each.merged ? Math.round(each.fixing + each.finding).toLocaleString('en-GB') : '')
  const share = (each: typeof last) => (each.share === null ? '' : `${Math.round(each.share)}%`)
  const part = (name: string, each: typeof last, value: number) => ({ name: each.merged ? `${name} ${Math.round(value)}` : name, tone: name === 'Fixing' ? 'plain' : 'dim' })
  const names = days.map((each, k) => (k === days.length - 1 ? 'Today so\u00a0far' : each.name))
  if (!days.some((each) => each.merged || each.share !== null)) return null
  const rows = (each: typeof last) => [
    { name: 'Fixes merged', value: each.merged.toLocaleString('en-GB'), said: days.map((d) => d.merged.toLocaleString('en-GB')), parts: days.map((d) => [{ tone: 'fixed', value: d.merged }]) },
    { name: 'Cents a merged fix', value: cents(each) || '–', said: days.map(cents), goal: cents_goal, tall: 88, names: [part('Fixing', each, each.fixing), part('Finding', each, each.finding), { name: `Goal ${cents_goal}`, tone: 'goal' }], parts: days.map((d) => [{ tone: 'plain', value: d.fixing }, { tone: 'dim', value: d.finding }]) },
    { name: 'Repairs that get through', value: share(each) || '–', said: days.map(share), parts: days.map((d) => (d.share === null ? [] : [{ tone: 'fixed', value: d.share }, { tone: 'bare', value: 100 - d.share }])) },
  ]
  return <Wide>{(wide) => <Probe count={days.length}>{(at) => <Trends wide={wide} at={at} days={names} rows={rows(days[at] ?? last)} />}</Probe>}</Wide>
}

function Itself({ facts, now }: { facts: Facts; now: number }) {
  const from = now - day
  const usd = facts.every.flatMap(tries).filter((s) => s.started_ms > from).reduce((sum, s) => sum + s.usd, 0)
  const { kind, word, note } = doing(facts, now)
  const spent = is_lost(facts.yard) || usd === 0 ? '' : `${money(usd)} in 24 hours`
  return <Row last lead={<Agent size={36} mood={kind === 'working' ? 'awake' : 'asleep'} />} href={to_view('performance')} title="Symbiote" note={kind === 'working' ? note : `${word}. ${note}`} end={<Words kind="small" firm>{spent || 'Speed and cost'}</Words>} />
}

export function Home({ facts, now }: { facts: Facts; now: number }) {
  const bugs = useMemo(() => bugs_by(facts, now), [facts, minute_of(now)])
  const lost = is_lost(facts.yard)
  const points = points_of(facts)
  const workers = useMemo(() => workers_of(facts), [facts])
  const stands = useMemo(() => stands_of(facts, bugs), [bugs])
  const shown = stands.filter((bug) => bug.is_proven).slice(0, rows_shown)
  return (
    <>
      <Counts bugs={bugs} lost={lost} />
      <div class="grid health">
        {!lost && <>
          {stands.length > 0 && <div class="full"><Stands stands={stands} now={now} /></div>}
          <div class="side"><OverDays days={bugs.days} /></div>
          <div class="wide">
            {facts.files.length ? <Crew small workers={workers}><Wide>{(wide) => <Ground facts={facts} wide={wide} tall={wide < 500 ? 340 : 188} now={now} />}</Wide></Crew> : <Empty title="Reading the code" body="" />}
            <Key><State kind="checked" word="Read since last change" /><State kind="changed" word="Changed since read" /><State kind="bare" word="Never read" />{facts.going.length > 0 && <State kind="working" />}</Key>
          </div>
          <div class="fact"><Read facts={facts} now={now} /></div>
          <div class="fact"><Fixed bugs={bugs} /></div>
          <div class="fact"><Rules facts={facts} now={now} /></div>
          <div class="full ruled"><Small facts={facts} bugs={bugs} now={now} /></div>
          {shown.length > 0 && (
            <div class={points.length ? 'wide' : 'full'}>
              <Panel bare title="Proven bugs, most serious first" note="">
                <OpenRows bugs={shown} facts={facts} now={now} />
                {bugs.open.length > shown.length && <a class="link" href={to_view('bugs/open')}><Words kind="small" firm>All bugs</Words></a>}
              </Panel>
            </div>
          )}
          {points.length > 0 && (
            <div class={shown.length ? 'side' : 'full'}>
              <Panel bare title="Waiting for you" note="">
                <div>{points.map((point, k) => <Focus key={point.title + point.quote} number={k + 1} tone={point.tone} title={point.title} quote={point.quote} note="" act={point.act} href={point.href} first={k === 0}><Proof point={point} /></Focus>)}</div>
              </Panel>
            </div>
          )}
        </>}
        <div class="full ruled">
          <Itself facts={facts} now={now} />
          {!lost && <Repairs facts={facts} now={now} />}
        </div>
      </div>
    </>
  )
}
