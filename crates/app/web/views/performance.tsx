import type { Facts } from '../facts'
import { early, many, money, order, span, spent, step_names, tries, useful } from '../facts'
import { Head } from '../head'
import { Bars, Columns, Figure, Panel } from '../parts'
import { Probe } from '../probe'
import type { Run } from '../store'
import { day_name } from './shared'

const tones: Partial<Record<Run['end']['kind'], string>> = { fixed: 'good', failed: 'bug', lost: 'dim', paused: 'dim' }
const short = (name: string) => name.slice(name.lastIndexOf('/') + 1)
const lost = (run: Run) => run.end.kind === 'lost' || run.end.kind === 'paused'

export function Performance({ facts, now }: { facts: Facts; now: number }) {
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
    const writer = tries(run).findLast((s) => s.action === 'repair' && s.result === 'proposed')?.model
    if (!writer) continue
    const own = written.get(writer) ?? { merged: 0, runs: 0 }
    written.set(writer, { merged: own.merged + Number(run.end.kind === 'fixed'), runs: own.runs + 1 })
  }
  const top = Math.max(1, ...[...written.values()].map((own) => own.merged))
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
            <Figure hero value={money(total)} label={`over ${many(every.length, 'run')}`} />
          </div>
        </Panel>
      </div>
      <div class="half">
        <Panel title="How runs end" note="Pale ones gave no answer, so their cost was lost.">
          <Bars rows={ends.map(([name, own]) => ({ name, said: `${own.length}, ${money(own.reduce((sum, r) => sum + spent(r), 0))}`, href: '', parts: [{ share: own.length / most, tone: tones[own[0]!.end.kind] ?? 'plain' }] }))} />
        </Panel>
      </div>
      <div class="half">
        <Panel title="Steps that give no answer" note="Orange is how often the reply was unreadable, cut off or out of budget. Grey is a usable answer, good or bad.">
          <Bars rows={steps.map((s) => ({ name: s.name, said: `${Math.round(100 * s.share)}% of ${s.count}`, href: '', parts: [{ share: s.share * 0.99, tone: 'plain' }, { share: (1 - s.share) * 0.99, tone: 'bug' }] }))} />
        </Panel>
      </div>
      <div class="half">
        <Panel title="Spent by day" note="On reading code and documents, and on proving and fixing what was found.">
          <Probe count={count}>{(at) => <Columns money at={at} height={180} names={[{ name: 'Reading', tone: 'dim' }, { name: 'Proving and fixing', tone: 'plain' }]} columns={days.map((d) => ({ name: day_name(d), parts: [{ value: paid.get(d)!.read, tone: 'dim' }, { value: paid.get(d)!.rest, tone: 'plain' }] }))} />}</Probe>
        </Panel>
      </div>
      <div class="half">
        <Panel title="Time for each step" note="The usual time, with half of them faster.">
          <Bars rows={steps.map((s) => ({ name: s.name, said: s.middle ? span(s.middle) : 'none', href: '', parts: [{ share: s.middle / slow, tone: 'plain' }] }))} />
        </Panel>
      </div>
      <div class="half">
        <Panel title="Models" note="What each one has cost, and how often its answer could be read. That doesn't mean it was right.">
          <Bars rows={[...models].sort((a, b) => b[1].usd - a[1].usd).map(([name, m]) => ({ name: short(name), said: `${money(m.usd)}, ${Math.round((100 * m.good) / m.steps)}% of ${many(m.steps, 'step')}`, href: '', parts: [{ share: m.usd / dear, tone: 'plain' }] }))} />
        </Panel>
      </div>
      <div class="half">
        <Panel title="Merged fixes" note="How many of the fixes each model wrote were merged. Runs that were cut off don't count.">
          <Bars rows={[...written].sort((a, b) => b[1].merged - a[1].merged).map(([name, own]) => ({ name: short(name), said: `${own.merged} of ${own.runs}`, href: '', parts: [{ share: own.merged / top, tone: 'good' }] }))} />
        </Panel>
      </div>
    </div>
    </>
  )
}
