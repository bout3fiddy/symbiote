import type { Facts } from '../facts'
import { ago, base, is_lost, many, money, spent, tries } from '../facts'
import type { Point } from '../focus'
import { points_of } from '../focus'
import { Head } from '../head'
import { to_bug, to_view } from '../links'
import { Empty, Event, Figure, Focus, Names, Panel, Row, Tally, Words } from '../parts'
import { useClock } from '../store'

const hour = 3_600_000

function Proof({ point: { sides, bugs } }: { point: Point }) {
  if (sides.length) return <div class="list">{sides.map(([title, note], k) => <Row key={title} title={title} note={note} end={<span />} last={k === sides.length - 1} />)}</div>
  return bugs.length ? <Names names={bugs.slice(0, 7).map((b) => b.title)} tone="good" more={bugs.length > 7 ? `and ${bugs.length - 7} more` : ''} /> : null
}

function last_day(facts: Facts, now: number): { value: string; name: string; note: string }[] {
  const from = now - 24 * hour
  const clean = facts.runs.filter((r) => (r.finished_ms ?? 0) > from && r.end.kind === 'clean')
  const usd = facts.every.flatMap(tries).filter((s) => s.started_ms > from).reduce((sum, s) => sum + s.usd, 0)
  const seen = facts.files.filter((f) => f.checks > 0).length
  const figures = [
    { value: String(facts.bugs.filter((b) => b.word === 'Fixed' && b.fixed_ms > from).length), name: 'Bugs fixed', note: 'in the last day' },
    { value: String(new Set(clean.map((r) => r.file)).size), name: 'Files clean', note: 'read, nothing wrong' },
    { value: facts.files.length ? `${Math.round((100 * seen) / facts.files.length)}%` : '0%', name: 'Checked', note: `of ${many(facts.files.length, 'file')} so far` },
    { value: money(usd), name: 'Spent', note: 'in the last day' },
  ]
  return is_lost(facts.yard) ? figures.map((each) => ({ ...each, value: '?' })) : figures
}

export function Home({ facts, size }: { facts: Facts; size: number }) {
  const now = useClock(false)
  const wide = size >= 1100
  if (facts.every.length === 0 && !is_lost(facts.yard)) {
    return (
      <>
        <Head title="Not started yet" note={facts.yard.project} />
        <div class="grid"><div class="full"><Empty title="No file here has been read" body="Run symbiote attach on this project and Symbiote starts looking for bugs. Until then, Code shows what is in it." /></div></div>
      </>
    )
  }
  const points = points_of(facts, now)
  const day = last_day(facts, now)
  const fixed = facts.bugs.filter((b) => b.word === 'Fixed').sort((a, b) => b.fixed_ms - a.fixed_ms)
  const shown = fixed.slice(0, size < 700 ? 4 : 8)
  return (
    <>
      <Head title={points.length ? `${many(points.length, 'thing')} to look at` : 'Nothing needs you'} note={points.length > 1 ? `${facts.yard.project}, most important first` : facts.yard.project}>
        {wide && <div class="days">{day.map((each) => <Tally key={each.name} {...each} />)}</div>}
      </Head>
      <div class="grid">
        <div class="points">
          {points.map((point, k) => <Focus key={point.title + point.quote} number={k + 1} tone={point.tone} title={point.title} quote={point.quote} note={point.note} act={point.act} href={point.href} first={k === 0}><Proof point={point} /></Focus>)}
          {points.length === 0 && <Empty title="Symbiote is getting on by itself" body="Anything that needs a person shows here first." />}
        </div>
        <div class="handled">
          {!wide && <Panel bare title="The last day" note=""><div class="figures">{day.map((each) => <Figure key={each.name} value={each.value} label={each.name.toLowerCase()} />)}</div></Panel>}
          <Panel bare title="Handled without you" note={fixed.length ? `Newest first, of ${many(fixed.length, 'bug')} fixed.` : ''}>
            {shown.length ? <div>{shown.map((b, k) => <a key={b.id} class="plain" data-press="" href={to_bug(b.id)}><Event tone="good" title={b.title} body={base(b.file)} when={ago(b.fixed_ms, now).replace(' ago', '')} took="" last={k === shown.length - 1} /></a>)}</div> : <Empty title={is_lost(facts.yard) ? 'Not known right now' : 'No bug fixed yet'} body="Each one shows here once its fix is merged." />}
          </Panel>
          {size < 700 && <Row last href={to_view('performance')} title="How well Symbiote works" note="Spending, speed and how runs end" end={<Words kind="small" firm>{is_lost(facts.yard) ? '' : `${money(facts.every.reduce((sum, r) => sum + spent(r), 0))} in all`}</Words>} />}
        </div>
      </div>
    </>
  )
}
