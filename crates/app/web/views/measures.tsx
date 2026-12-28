import { useMemo } from 'preact/hooks'
import type { Facts } from '../facts'
import { early, many, money, order, span, spent, step_names, tries, useful, wrote } from '../facts'
import { repairs_by } from '../health'
import { Bars, Columns, Panel, Strip, Trends, Words } from '../parts'
import { to_inside } from '../links'
import { Probe } from '../probe'
import type { Run } from '../store'
import { minute_ms } from '../store'
import { Wide } from '../whole'
import { day_name } from './shared'

const tones: Partial<Record<Run['end']['kind'], string>> = { fixed: 'good', failed: 'bug', lost: 'dim', paused: 'dim' }
const short = (name: string) => name.slice(name.lastIndexOf('/') + 1)
const lost = (run: Run) => run.end.kind === 'lost' || run.end.kind === 'paused'

function measured(facts: Facts, now: number) {
  const ended = (r: Run) => !facts.yard.active.includes(r.id)
  const [every, runs] = [facts.every.filter(ended), facts.runs.filter(ended)]
  const total = every.reduce((sum, r) => sum + spent(r), 0)
  const fixed = facts.bugs.filter((b) => b.kind === 'fixed').length
  const real = facts.bugs.filter((b) => b.kind !== 'quiet').length
  const by_end = new Map<string, Run[]>()
  for (const run of runs) by_end.set(run.end.said, [...(by_end.get(run.end.said) ?? []), run])
  const ends = [...by_end].sort((a, b) => b[1].length - a[1].length)
  const most = Math.max(1, ends[0]?.[1].length ?? 0)
  const wasted = runs.filter(lost)
  const steps = [...early, ...order].flatMap((action) => {
    const all = every.flatMap((r) => r.steps.filter((s) => s.action === action && s.ms !== null))
    const good = all.filter(useful).length
    const times = all.map((s) => s.ms!).sort((a, b) => a - b)
    if (all.length === 0 && early.includes(action)) return []
    return [{ name: step_names[action]!, share: good / Math.max(1, all.length), count: all.length, middle: times[Math.floor(times.length / 2)] ?? 0 }]
  })
  const key = (ms: number) => new Date(ms).toLocaleDateString('sv-SE')
  const first = Math.min(now, ...every.map((r) => r.started_ms))
  const midnight = (ms: number) => new Date(ms).setHours(0, 0, 0, 0)
  const count = Math.min(30, Math.round((midnight(now) - midnight(first)) / 86_400_000) + 1)
  const days = Array.from({ length: count }, (_, k) => key(now - (count - 1 - k) * 86_400_000))
  const paid = new Map(days.map((d) => [d, { read: 0, rest: 0 }]))
  const models = new Map<string, { usd: number; steps: number; good: number }>()
  for (const run of every) for (const s of tries(run)) {
    const day = paid.get(key(s.started_ms))
    if (day) day[s.action === 'hunt' || early.includes(s.action) ? 'read' : 'rest'] += s.usd
    if (!s.model) continue
    const model = models.get(s.model) ?? { usd: 0, steps: 0, good: 0 }
    const counts = run.steps.includes(s)
    models.set(s.model, { usd: model.usd + s.usd, steps: model.steps + Number(counts), good: model.good + Number(counts && useful(s)) })
  }
  const written = new Map<string, { merged: number; runs: number }>()
  for (const run of runs.filter((r) => !lost(r))) {
    const writer = tries(run).findLast(wrote)?.model
    if (!writer) continue
    const own = written.get(writer) ?? { merged: 0, runs: 0 }
    written.set(writer, { merged: own.merged + Number(run.end.kind === 'fixed'), runs: own.runs + 1 })
  }
  const top = Math.max(1, ...[...written.values()].map((own) => own.merged))
  const dear = Math.max(0.01, ...[...models.values()].map((m) => m.usd))
  const slow = Math.max(1, ...steps.map((s) => s.middle))
  return { total, fixed, real, runs, every, wasted, ends, most, steps, slow, count, days, paid, models, dear, written, top }
}

const beat_ms = 60_000
export const measures = ['cost', 'answers', 'speed', 'writers'] as const
export type Measure = (typeof measures)[number]
const use_measured = (facts: Facts, now: number) => useMemo(() => measured(facts, now), [facts, Math.floor(now / beat_ms)])

const cents_goal = 10

function Repairs({ facts, now }: { facts: Facts; now: number }) {
  const { days, last } = useMemo(() => repairs_by(facts, now), [facts, Math.floor(now / minute_ms)])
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

export const measure_titles: Record<Measure, [string, string]> = {
  cost: ['What it costs', 'Costs are estimates from Symbiote’s own price list.'],
  answers: ['Runs that gave an answer', 'A run without an answer costs money and settles nothing.'],
  speed: ['How long each step takes', 'The usual time, over every run so far.'],
  writers: ['Which models write good fixes', 'A fix counts once it is merged.'],
}

export function Doors({ facts, now }: { facts: Facts; now: number }) {
  const { total, fixed, runs, wasted, steps, written, paid } = use_measured(facts, now)
  const slowest = [...steps].sort((a, b) => b.middle - a.middle)[0]
  const best = [...written].sort((a, b) => b[1].merged - a[1].merged)[0]
  const read = [...paid.values()].reduce((sum, each) => sum + each.read, 0)
  const rest = [...paid.values()].reduce((sum, each) => sum + each.rest, 0)
  const doors: { id: Measure; value: string; label: string; parts: { tone: string; share: number }[] }[] = [
    { id: 'cost', value: fixed ? money(total / fixed) : '–', label: 'for each bug fixed', parts: [{ tone: 'plain', share: rest }, { tone: 'dim', share: read }] },
    { id: 'answers', value: `${Math.round(100 - (100 * wasted.length) / Math.max(1, runs.length))}%`, label: 'of runs gave an answer', parts: [{ tone: 'plain', share: runs.length - wasted.length }, { tone: 'bare', share: wasted.length }] },
    { id: 'speed', value: slowest?.middle ? span(slowest.middle) : '–', label: slowest?.middle ? `for ${slowest.name}, the slowest step` : 'no step timed yet', parts: steps.map((step) => ({ tone: step === slowest ? 'plain' : 'dim', share: step.middle })) },
    { id: 'writers', value: best ? `${best[1].merged} of ${best[1].runs}` : '–', label: best ? `fixes merged from ${short(best[0])}` : 'no fix written yet', parts: best ? [{ tone: 'checked', share: best[1].merged }, { tone: 'bare', share: best[1].runs - best[1].merged }] : [] },
  ]
  return (
    <div class="doors">
      {doors.map(({ id, value, label, parts }) => <a key={id} class="door" href={to_inside('more', id)} data-press=""><Words kind="figure">{value}</Words><Words kind="small" tone="quiet">{label}</Words><span class="bar"><Strip parts={parts} tall={8} /></span></a>)}
    </div>
  )
}

export function Measured({ facts, now, of }: { facts: Facts; now: number; of: Measure }) {
  const { ends, most, steps, slow, count, days, paid, models, dear, written, top } = use_measured(facts, now)
  if (of === 'cost') return (
    <>
        <Panel bare title="Fixes, day by day" note="How many were merged, what each one cost, and how many got through.">
          <Repairs facts={facts} now={now} />
        </Panel>
        <Panel bare title="Spent by day" note="On reading code and documents, and on proving and fixing what was found.">
          <Probe count={count}>{(at) => <Columns money at={at} height={180} names={[{ name: 'Reading', tone: 'dim' }, { name: 'Proving and fixing', tone: 'plain' }]} columns={days.map((d) => ({ name: day_name(d), parts: [{ value: paid.get(d)!.read, tone: 'dim' }, { value: paid.get(d)!.rest, tone: 'plain' }] }))} />}</Probe>
        </Panel>
        <Panel bare title="Models" note="What each one has cost, and how often its answer could be read. That doesn't mean it was right.">
          <Bars rows={[...models].sort((a, b) => b[1].usd - a[1].usd).map(([name, m]) => ({ name: short(name), said: `${money(m.usd)}, ${Math.round((100 * m.good) / m.steps)}% of ${many(m.steps, 'step')}`, href: '', parts: [{ share: m.usd / dear, tone: 'plain' }] }))} />
        </Panel>
    </>
  )
  if (of === 'answers') return (
    <>
        <Panel bare title="How runs end" note="Pale ones gave no answer, so their cost was lost.">
          <Bars rows={ends.map(([name, own]) => ({ name, said: `${own.length}, ${money(own.reduce((sum, r) => sum + spent(r), 0))}`, href: '', parts: [{ share: own.length / most, tone: tones[own[0]!.end.kind] ?? 'plain' }] }))} />
        </Panel>
        <Panel bare title="Steps that give no answer" note="Orange is how often the reply was unreadable, cut off or out of budget. Grey is a usable answer, good or bad.">
          <Bars rows={steps.map((s) => ({ name: s.name, said: `${Math.round(100 * s.share)}% of ${s.count}`, href: '', parts: [{ share: s.share * 0.99, tone: 'plain' }, { share: (1 - s.share) * 0.99, tone: 'bug' }] }))} />
        </Panel>
    </>
  )
  if (of === 'speed') return <Panel bare title="Time for each step" note="The usual time, with half of them faster.">
          <Bars rows={steps.map((s) => ({ name: s.name, said: s.middle ? span(s.middle) : 'none', href: '', parts: [{ share: s.middle / slow, tone: 'plain' }] }))} />
        </Panel>
  return <Panel bare title="Merged fixes" note="How many of the fixes each model wrote were merged. Runs that were cut off don't count.">
          <Bars rows={[...written].sort((a, b) => b[1].merged - a[1].merged).map(([name, own]) => ({ name: short(name), said: `${own.merged} of ${own.runs}`, href: '', parts: [{ share: own.merged / top, tone: 'good' }] }))} />
        </Panel>
}
