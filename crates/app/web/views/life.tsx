import { useState } from 'preact/hooks'
import { span, step_names } from '../facts'
import { Agent, Words } from '../parts'
import type { Step } from '../store'

const steps_most = 12
const [step_least, sooner_wide] = [64, 40]
const refused = new Set(['rejected', 'checks_failed', 'probe_failed', 'did_not_fail', 'inconsistent', 'invalid_probe', 'no_valid_edit', 'failed', 'wrong_invariant'])
const cut_short = new Set(['error', 'interrupted', 'reconciled'])
const word_of = { now: 'at work', bad: 'turned down', cut: 'cut short', good: 'done' }

const is_going = (step: Step, now: number) => step.ms === null || step.started_ms + step.ms > now

export function tone_of(step: Step, now: number): keyof typeof word_of {
  if (is_going(step, now) || step.result === 'pending') return 'now'
  return refused.has(step.result) ? 'bad' : cut_short.has(step.result) ? 'cut' : 'good'
}

export function Life({ steps, now, wide, at, pick }: { steps: Step[]; now: number; wide: number; at?: number; pick?: (step: Step) => void }) {
  const [back, go] = useState(0)
  const all = steps.filter(({ action, started_ms }) => step_names[action] && started_ms <= now)
  const most = Math.max(3, Math.min(steps_most, Math.floor((wide - 2 * sooner_wide) / step_least)))
  const end = Math.max(Math.min(most, all.length), all.length - back)
  const shown = all.slice(Math.max(0, end - most), end)
  const [before, after] = [end - shown.length, all.length - end]
  const held = at ?? all.at(-1)?.started_ms
  const more = (count: number, by: number, side: string) => count > 0 && <li class={side}>{pick ? <button onClick={() => go(Math.max(0, back + by))} aria-label={by > 0 ? 'Earlier steps' : 'Later steps'}><Words kind="small" firm tone="quiet">{`+${count}`}</Words></button> : <Words kind="small" firm tone="quiet">{`+${count}`}</Words>}</li>
  return (
    <ol class="life" style={{ gridTemplateColumns: `repeat(${shown.length}, minmax(0, 1fr))`, paddingInline: all.length > most ? sooner_wide : 0 }} aria-label="Its life so far">
      {shown.map((step, k) => {
        const tone = tone_of(step, now)
        const name = step_names[step.action]!
        const took = span(is_going(step, now) ? now - step.started_ms : step.ms ?? 0)
        const body = <><span class="then"><Agent size={28} does={name} wears={name} seed={k} /></span><i /><Words kind="small" firm tone={tone === 'now' ? 'work' : tone === 'bad' ? 'bug' : 'ink'} cut>{name}</Words><Words kind="small" tone="quiet" cut>{took}</Words></>
        return <li key={`${step.action} ${step.started_ms}`} data-tone={tone} data-at={step.started_ms === held ? '' : undefined} title={`${name}, ${word_of[tone]}, ${took}`}>{pick ? <button onClick={() => pick(step)} aria-pressed={step.started_ms === held}>{body}</button> : body}</li>
      })}
      {more(before, most - 1, 'sooner')}
      {more(after, 1 - most, 'later')}
    </ol>
  )
}
