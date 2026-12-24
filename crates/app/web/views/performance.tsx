import type { Facts } from '../facts'
import { ending, many, money, order, span, spent, step_names, tries, useful } from '../facts'
import { Head } from '../head'
import { Bars, Columns, Figure, Panel } from '../parts'
import { Probe } from '../probe'
import { day_name } from './shared'

const tones: Record<string, string> = { 'Nothing found': 'plain', 'Bug fixed': 'good', 'False alarm': 'plain', 'Fix failed': 'bug', 'Tests already failing': 'dim', 'Unusable reply': 'dim', 'Reply cut off': 'dim', 'Out of budget': 'dim', 'Stopped early': 'dim' }
const lost = new Set(['Unusable reply', 'Reply cut off', 'Out of budget', 'Stopped early', 'Tests already failing'])

export function Performance({ facts, now }: { facts: Facts; now: number }) {
  const runs = facts.runs.filter((r) => !facts.yard.active.includes(r.id))
  const total = runs.reduce((sum, r) => sum + spent(r), 0)
  const fixed = facts.bugs.filter((b) => b.kind === 'fixed').length
  const real = facts.bugs.filter((b) => b.kind !== 'quiet').length
  const ends = new Map<string, number>()
  for (const run of runs) ends.set(ending(run, false), (ends.get(ending(run, false)) ?? 0) + 1)
  const most = Math.max(1, ...ends.values())
  const wasted = runs.filter((r) => lost.has(ending(r, false)))
  const steps = order.map((action) => {
    const all = runs.flatMap((r) => r.steps.filter((s) => s.action === action && s.ms !== null))
    const good = all.filter(useful).length
    const times = all.map((s) => s.ms!).sort((a, b) => a - b)
    return { name: step_names[action]!, share: good / Math.max(1, all.length), count: all.length, middle: times[Math.floor(times.length / 2)] ?? 0 }
  })
  const key = (ms: number) => new Date(ms).toLocaleDateString('sv-SE')
  const first = Math.min(now, ...runs.map((r) => r.started_ms))
  const midnight = (ms: number) => new Date(ms).setHours(0, 0, 0, 0)
  const count = Math.min(30, Math.round((midnight(now) - midnight(first)) / 86_400_000) + 1)
  const days = Array.from({ length: count }, (_, k) => key(now - (count - 1 - k) * 86_400_000))
  const paid = new Map(days.map((d) => [d, { read: 0, rest: 0 }]))
  const models = new Map<string, { usd: number; steps: number; good: number }>()
  for (const run of runs) for (const s of tries(run)) {
    const day = paid.get(key(s.started_ms))
    if (day) day[s.action === 'hunt' ? 'read' : 'rest'] += s.usd
    if (!s.model) continue
    const model = models.get(s.model) ?? { usd: 0, steps: 0, good: 0 }
    const counts = run.steps.includes(s)
    models.set(s.model, { usd: model.usd + s.usd, steps: model.steps + Number(counts), good: model.good + Number(counts && useful(s)) })
  }
  const dear = Math.max(0.01, ...[...models.values()].map((m) => m.usd))
  const slow = Math.max(1, ...steps.map((s) => s.middle))
  return (
    <>
    <Head title="Performance" note="How well Symbiote itself runs. Costs are estimates from its own price list." />
    <div class="grid">
      <div class="full">
        <Panel title="" note="">
          <div class="figures">
            <Figure hero value={fixed ? money(total / fixed) : 'none yet'} label="for each bug fixed" />
            <Figure hero value={real ? money(total / real) : 'none yet'} label="for each real bug" />
            <Figure hero tone="bug" value={`${Math.round((100 * wasted.length) / Math.max(1, runs.length))}%`} label="of runs gave no answer" />
            <Figure hero value={money(total)} label={`over ${many(runs.length, 'run')}`} />
          </div>
        </Panel>
      </div>
      <div class="half">
        <Panel title="How runs end" note="Pale ones gave no answer, so their cost was lost.">
          <Bars rows={[...ends].sort((a, b) => b[1] - a[1]).map(([name, n]) => ({ name, said: `${n}, ${money(runs.filter((r) => ending(r, false) === name).reduce((sum, r) => sum + spent(r), 0))}`, href: '', parts: [{ share: n / most, tone: tones[name] ?? 'dim' }] }))} />
        </Panel>
      </div>
      <div class="half">
        <Panel title="Steps that give no answer" note="Orange is how often the reply was unreadable, cut off or out of budget. Grey is a usable answer, good or bad.">
          <Bars rows={steps.map((s) => ({ name: s.name, said: `${Math.round(100 * s.share)}% of ${s.count}`, href: '', parts: [{ share: s.share * 0.99, tone: 'plain' }, { share: (1 - s.share) * 0.99, tone: 'bug' }] }))} />
        </Panel>
      </div>
      <div class="half">
        <Panel title="Spent by day" note="On reading files, and on proving and fixing what was found.">
          <Probe count={count}>{(at) => <Columns money at={at} height={180} names={[{ name: 'Reading', tone: 'dim' }, { name: 'Proving and fixing', tone: 'plain' }]} columns={days.map((d) => ({ name: day_name(d), parts: [{ value: paid.get(d)!.read, tone: 'dim' }, { value: paid.get(d)!.rest, tone: 'plain' }] }))} />}</Probe>
        </Panel>
      </div>
      <div class="half">
        <Panel title="Time for each step" note="The usual time, with half of them faster.">
          <Bars rows={steps.map((s) => ({ name: s.name, said: s.middle ? span(s.middle) : 'none', href: '', parts: [{ share: s.middle / slow, tone: 'plain' }] }))} />
        </Panel>
      </div>
      <div class="full">
        <Panel title="Models" note="What each one has cost, and how often its answer was usable.">
          <Bars rows={[...models].sort((a, b) => b[1].usd - a[1].usd).map(([name, m]) => ({ name: name.slice(name.lastIndexOf('/') + 1), said: `${money(m.usd)}, ${Math.round((100 * m.good) / m.steps)}% of ${many(m.steps, 'step')}`, href: '', parts: [{ share: m.usd / dear, tone: 'plain' }] }))} />
        </Panel>
      </div>
    </div>
    </>
  )
}
