import { useMemo, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { early, many, money, order, span, step_names, tries, wrote } from '../facts'
import { Choice, Words } from '../parts'
import type { Step } from '../store'
import { minute_ms } from '../store'

type Part = { model: string; action: string; usd: number; ms: number; end: 'good' | 'bad' | 'cut' }
type Sum = { count: number; good: number; bad: number; usd: number; middle: number }
type Look = { said: (sum: Sum, all: number) => string; value: (sum: Sum, all: number) => number; lead: 1 | -1 | 0 }

const views = ['Work', 'Answered', 'Cost', 'Time'] as const
type View = (typeof views)[number]
const sides = ['Bugs', 'Rules']
const least = 20
const poor = 80
const bare: Sum = { count: 0, good: 0, bad: 0, usd: 0, middle: 0 }
const verdicts = new Set(['approved', 'rejected', 'supported'])
const cut_short = new Set(['interrupted', 'discarded', 'voter_skipped', 'not_asked', 'no_known_price', 'provider_budget_paused'])
const shared = new Set(['repair', 'verify', 'review'])
const rate = ({ good, bad }: Sum) => (good + bad ? Math.round((100 * good) / (good + bad)) : 0)
const price = ({ usd, count }: Sum) => (count ? usd / count : 0)
const cents = (usd: number) => (usd >= 1 ? money(usd) : `${(100 * usd).toFixed(usd < 0.1 ? 1 : 0)}¢`)
const short = (name: string) => name.slice(name.lastIndexOf('/') + 1)

const looks: Record<View, Look> = {
  Work: { said: ({ count }, all) => `${Math.round((100 * count) / Math.max(1, all))}%`, value: ({ count }) => count, lead: 1 },
  Answered: { said: (sum) => `${rate(sum)}%`, value: rate, lead: 1 },
  Cost: { said: (sum) => cents(price(sum)), value: price, lead: -1 },
  Time: { said: ({ middle }) => (middle ? span(middle) : ''), value: ({ middle }) => middle, lead: -1 },
}

function end_of(said: string | null): Part['end'] {
  if (!said || verdicts.has(said)) return 'good'
  return cut_short.has(said) ? 'cut' : 'bad'
}

function parts_of(step: Step): Part[] {
  const { action, model, usd, ms, result, reason, parts } = step
  if (parts?.length) return parts.map((part) => ({ action, model: part.model, usd: part.usd, ms: part.ms, end: end_of(part.said) }))
  if (!model || ms === null || (!step.tokens && !usd && result !== 'error')) return []
  const end = result === 'interrupted' ? 'cut' : result === 'error' ? end_of(reason ?? 'error') : 'good'
  return [{ action, model, usd, ms, end }]
}

function sum_of(parts: Part[]): Sum {
  const times = parts.filter(({ end, ms }) => end === 'good' && ms > 0).map(({ ms }) => ms).sort((a, b) => a - b)
  const ends = (end: Part['end']) => parts.filter((part) => part.end === end).length
  return { count: parts.length, good: ends('good'), bad: ends('bad'), usd: parts.reduce((sum, { usd }) => sum + usd, 0), middle: times[Math.floor(times.length / 2)] ?? 0 }
}

function gathered(facts: Facts) {
  const whole = new Map<string, Part>()
  const fixes = new Map<string, { merged: number; all: number }>()
  const seen = new Set<string>()
  for (const run of facts.every) {
    for (const step of tries(run)) for (const part of parts_of(step)) {
      const key = `${shared.has(step.action) ? '' : run.id} ${step.action} ${step.started_ms} ${part.model}`
      const old = whole.get(key)
      whole.set(key, old ? { ...old, usd: old.usd + part.usd, ms: old.ms + part.ms } : part)
    }
    const fix = tries(run).findLast(wrote)
    if (!fix?.model || facts.yard.active.includes(run.id) || ['lost', 'paused'].includes(run.end.kind)) continue
    const key = `${fix.started_ms}`
    if (seen.has(key)) continue
    seen.add(key)
    const own = fixes.get(fix.model) ?? { merged: 0, all: 0 }
    fixes.set(fix.model, { merged: own.merged + Number(run.end.kind === 'fixed'), all: own.all + 1 })
  }
  const all = [...whole.values()]
  const steps = [...order, ...early].filter((action) => all.some((part) => part.action === action))
  const rows = [...new Set(all.map(({ model }) => model))].map((model) => {
    const own = all.filter((part) => part.model === model)
    return { model, total: sum_of(own), fixes: fixes.get(model) ?? { merged: 0, all: 0 }, cells: new Map(steps.map((action) => [action, sum_of(own.filter((part) => part.action === action))])) }
  }).sort((a, b) => b.total.count - a.total.count)
  return { steps, rows }
}

export function Models({ facts, now, narrow }: { facts: Facts; now: number; narrow: boolean }) {
  const { steps, rows } = useMemo(() => gathered(facts), [facts, Math.floor(now / minute_ms)])
  const [view, turn] = useState<View>('Work')
  const [side, choose] = useState(sides[0]!)
  if (!rows.length) return null
  const { said, value, lead } = looks[view]
  const shown = steps.filter((action) => !narrow || early.includes(action) === (side === 'Rules'))
  const columns = new Map(shown.map((action) => {
    const own = rows.map(({ cells }) => cells.get(action)!)
    const able = own.filter((sum) => sum.count >= least).map((sum) => value(sum, 0)).filter(Boolean)
    return [action, { all: own.reduce((total, { count }) => total + count, 0), top: Math.max(...own.map((sum) => value(sum, 0)), 0), best: lead > 0 ? Math.max(...able) : Math.min(...able) }]
  }))
  const picked = (e: MouseEvent) => (e.target as Element).closest('a')?.getAttribute('layer-name') ?? ''
  return (
    <section class="models">
      <div class="title"><Words kind="title">Models</Words></div>
      <div class="models-by">
        <div onClick={(e) => turn(views.find((each) => each === picked(e)) ?? view)}><Choice options={[...views]} value={view} hrefs={[]} /></div>
        {narrow && <div onClick={(e) => choose(picked(e) || side)}><Choice options={sides} value={side} hrefs={[]} /></div>}
      </div>
      <div class="models-in" role="table" aria-label={`Models by step, ${view}`} style={{ '--steps': shown.length }}>
        <div role="row" class="models-row models-top">
          <span role="columnheader" />
          {shown.map((action) => <span key={action} role="columnheader"><Words kind="small" firm>{step_names[action]!}</Words></span>)}
          <span role="columnheader"><Words kind="small" firm>Merged</Words></span>
          <span role="columnheader"><Words kind="small" firm>Spent</Words></span>
        </div>
        {rows.map(({ model, total, fixes, cells }) => (
          <div key={model} role="row" class="models-row">
            <span role="rowheader" title={model}><Words kind="small" firm cut>{short(model)}</Words></span>
            {shown.map((action) => {
              const sum = cells.get(action) ?? bare
              const { all, top, best } = columns.get(action)!
              if (!sum.count) return <span key={action} role="cell" class="models-cell" aria-label="None" />
              const is_known = sum.count >= least
              const tone = is_known && value(sum, all) === best ? (view === 'Work' ? 'lead' : 'best') : view === 'Answered' && is_known && rate(sum) < poor ? 'poor' : is_known ? '' : 'few'
              const full = `${short(model)}, ${step_names[action]}: ${many(sum.count, 'step')}, ${rate(sum)}% answered, ${cents(price(sum))} a step, ${span(sum.middle)}, ${money(sum.usd)} in all`
              return <span key={action} role="cell" class="models-cell" data-tone={tone} title={full} aria-label={full}><Words kind="small" firm>{said(sum, all)}</Words><i style={{ width: `${Math.max(2, (100 * value(sum, all)) / Math.max(top, 0.000001))}%` }} /></span>
            })}
            <span role="cell" class="models-end" title={`${fixes.merged} of ${many(fixes.all, 'fix', 'fixes')} merged`}><Words kind="small" firm tone="good">{fixes.all ? `${fixes.merged}/${fixes.all}` : ''}</Words></span>
            <span role="cell" class="models-end"><Words kind="small" tone="quiet">{money(total.usd)}</Words></span>
          </div>
        ))}
      </div>
    </section>
  )
}
