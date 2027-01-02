import { useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { base, clock, ending, is_early, money, span, spent, time, track, tries } from '../facts'
import { Head } from '../head'
import { use_told } from '../known'
import { to_file } from '../links'
import { Choice, Empty, Event, Figure, Panel, Prose, Steps } from '../parts'
import { useClock } from '../store'
import { event } from '../story'
import { Lesson } from './lesson'
import { CodeOf } from './shared'

export function RunView({ facts, id }: { facts: Facts; id: number }) {
  const run = facts.yard.runs.get(id)
  const going = facts.yard.active.includes(id)
  const now = useClock(going)
  const told = use_told(run)
  const [view, turn] = useState('The code')
  if (!run) return <Empty title="That run is not here" body="Symbiote no longer keeps its record." />
  const end = run.finished_ms ?? now
  return (
    <>
    <Head title={going ? `Working on ${base(run.file)}` : ending(run, false)} back={base(run.file)} to={to_file(run.file)} live={going} note={run.title && run.end.kind !== 'clean' ? run.title : `Run ${run.id}`} />
    <div class="grid">
      <div class="full">
        <div class="figures">
          <Figure value={going ? clock(end - run.started_ms) : span(end - run.started_ms)} label={going ? 'so far' : 'from start to end'} />
          <Figure value={money(spent(run))} label="spent" />
          <Figure value={`${Math.round(tries(run).reduce((sum, s) => sum + s.tokens, 0) / 1000).toLocaleString('en-GB')}k`} label="tokens read and written" />
        </div>
        {!is_early(run) && <Steps states={track(run, going)} />}
      </div>
      {is_early(run) && <Lesson facts={facts} run={run} told={told} />}
      <div class={run.title ? 'half' : 'full'}>
        <Panel title="What happened" note={`Run ${run.id}, started at ${time(run.started_ms)}.`}>
          <div>{run.steps.map((step, k) => {
            const said = event(run, step, k, told ?? null)
            return <Event key={k} title={said.title} body="" tone={said.tone} when={time(step.started_ms)} took={step.ms === null ? clock(now - step.started_ms) : span(step.ms)} last={k === run.steps.length - 1}>{said.body.length > 0 ? <Prose kind="small" tone="quiet" blocks={said.body} /> : <></>}</Event>
          })}</div>
        </Panel>
      </div>
      {run.title && told && (
        <div class="half">
          <Panel title="Proof" note="">
            <div onClick={(e) => {
              const name = (e.target as Element).closest('a')?.getAttribute('layer-name')
              if (name) turn(name)
            }}><Choice options={['The code', 'The test', 'The fix']} value={view} hrefs={[]} /></div>
            <CodeOf run={run} told={told} view={view} />
          </Panel>
        </div>
      )}
    </div>
    </>
  )
}
