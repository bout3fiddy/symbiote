import type { Facts } from '../facts'
import { ago, base, many, money, spent, time } from '../facts'
import type { Point } from '../focus'
import { fell, paused, points_of } from '../focus'
import { Head } from '../head'
import { to_bug, to_file, to_view } from '../links'
import { Bars, Columns, Empty, Event, Figure, Focus, Names, Panel, Row, Tally, Tries, Words } from '../parts'
import { useClock } from '../store'

const hour = 3_600_000

function Proof({ point, facts, now }: { point: Point; facts: Facts; now: number }) {
  if (point.kind === 'stuck') return <Tries tries={point.bugs[0]!.runs.filter((r) => r.steps.length > 0).slice(-6).map((r) => (fell(r.outcome) ? { name: 'Failed', tone: 'bug' } : { name: 'No result', tone: 'dim' }))} />
  if (point.kind === 'money') {
    const hours = Array.from({ length: 24 }, (_, k) => {
      const from = now - (24 - k) * hour
      const own = facts.runs.filter((r) => r.started_ms >= from && r.started_ms < from + hour)
      const cut = own.filter(paused).length
      return { name: time(from), parts: [{ value: cut, tone: 'plain' }, { value: own.length - cut, tone: 'dim' }] }
    })
    return <Columns columns={hours} height={84} names={[{ name: 'Stopped', tone: 'plain' }, { name: 'Other runs', tone: 'dim' }]} />
  }
  if (point.kind === 'unread') {
    const files = point.files.map((path) => facts.by_path.get(path)!)
    const most = Math.max(1, ...files.map((f) => f.month))
    return <Bars rows={files.map((f) => ({ name: base(f.path), said: `${many(f.month, 'edit')} this month`, href: to_file(f.path), parts: [{ share: f.month / most, tone: 'bare' }] }))} />
  }
  const shown = point.bugs.slice(0, 7)
  return shown.length ? <Names names={shown.map((b) => b.title)} tone={point.tone === 'bug' ? 'bug' : 'good'} more={point.bugs.length > 7 ? `and ${point.bugs.length - 7} more` : ''} /> : null
}

function last_day(facts: Facts, now: number): { value: string; name: string; note: string }[] {
  const from = now - 24 * hour
  const clean = facts.runs.filter((r) => (r.finished_ms ?? 0) > from && r.outcome === 'no_finding')
  const usd = facts.runs.flatMap((r) => r.steps).filter((s) => s.started_ms > from).reduce((sum, s) => sum + s.usd, 0)
  const seen = facts.files.filter((f) => f.checks > 0).length
  return [
    { value: String(facts.bugs.filter((b) => b.fixed_ms > from).length), name: 'Bugs fixed', note: 'in the last day' },
    { value: String(new Set(clean.map((r) => r.file)).size), name: 'Files clean', note: 'read, nothing wrong' },
    { value: facts.files.length ? `${Math.round((100 * seen) / facts.files.length)}%` : '0%', name: 'Checked', note: `of ${many(facts.files.length, 'file')} so far` },
    { value: money(usd), name: 'Spent', note: 'in the last day' },
  ]
}

export function Home({ facts, size }: { facts: Facts; size: number }) {
  const now = useClock(false)
  const wide = size >= 1100
  if (facts.runs.length === 0) {
    return (
      <>
        <Head title="Not started yet" note={facts.yard.project} />
        <div class="grid"><div class="full"><Empty title="No file here has been read" body="Run symbiote attach on this project and Symbiote starts looking for bugs. Until then, Code shows what is in it." /></div></div>
      </>
    )
  }
  const points = points_of(facts, now)
  const day = last_day(facts, now)
  const fixed = facts.bugs.filter((b) => b.kind === 'fixed').sort((a, b) => b.fixed_ms - a.fixed_ms)
  const shown = fixed.slice(0, size < 700 ? 4 : 8)
  return (
    <>
      <Head title={points.length ? `${many(points.length, 'thing')} to look at` : 'Nothing needs you'} note={points.length > 1 ? `${facts.yard.project}, most important first` : facts.yard.project}>
        {wide && <div class="days">{day.map((each) => <Tally key={each.name} {...each} />)}</div>}
      </Head>
      <div class="grid">
        <div class="points">
          {points.map((point, k) => <Focus key={point.title + point.quote} number={k + 1} tone={point.tone} title={point.title} quote={point.quote} note={point.note} act={point.act} href={point.href} first={k === 0}><Proof point={point} facts={facts} now={now} /></Focus>)}
          {points.length === 0 && <Empty title="Symbiote is getting on by itself" body="Anything that needs a person shows here first." />}
        </div>
        <div class="handled">
          {!wide && <Panel bare title="The last day" note=""><div class="figures">{day.map((each) => <Figure key={each.name} value={each.value} label={each.name.toLowerCase()} />)}</div></Panel>}
          <Panel bare title="Handled without you" note={fixed.length ? `Newest first, of ${many(fixed.length, 'bug')} fixed.` : ''}>
            {shown.length ? <div>{shown.map((b, k) => <a key={b.id} class="plain" data-press="" href={to_bug(b.id)}><Event tone="good" title={b.title} body={base(b.file)} when={ago(b.fixed_ms, now).replace(' ago', '')} took="" last={k === shown.length - 1} /></a>)}</div> : <Empty title="No bug fixed yet" body="Each one shows here once its fix is merged." />}
          </Panel>
          {size < 700 && <Row last href={to_view('performance')} title="How well Symbiote works" note="Spending, speed and how runs end" end={<Words kind="small" firm>{`${money(facts.runs.reduce((sum, r) => sum + spent(r), 0))} in all`}</Words>} />}
        </div>
      </div>
    </>
  )
}
