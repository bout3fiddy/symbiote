import { useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { ago, answered, base, clock, limits, many, money, time, track } from '../facts'
import { to_area, to_bug, to_file, to_run } from '../links'
import { Columns, Empty, Event, Figure, Hull, Job, Key, Meter, Panel, Row, State, Words } from '../parts'
import { Probe } from '../probe'
import { useClock } from '../store'
import { doing, event } from '../story'

const kinds: Record<string, 'open' | 'fixed' | 'checked' | 'bare' | 'working'> = { open: 'open', fixed: 'fixed', checked: 'checked', bare: 'bare', working: 'working' }

function Going({ facts }: { facts: Facts }) {
  const now = useClock(facts.going.length > 0)
  if (facts.going.length === 0) return <Empty title="Symbiote is between files" body="The next run shows here as soon as it starts." />
  return (
    <div class="stack">
      {facts.going.map((run) => (
        <Job key={run.id} href={to_run(run.id)} file={base(run.file)} area={facts.by_path.get(run.file)?.area ?? 'the project'} doing={doing(run)} time={clock(now - (run.steps.at(-1)?.started_ms ?? run.started_ms))} states={track(run, true)} />
      ))}
    </div>
  )
}

export function Now({ facts, focus, narrow }: { facts: Facts; focus: string; narrow: boolean }) {
  const [chosen, choose] = useState('')
  const now = useClock(false)
  const { files, bugs, runs, yard, areas } = facts
  const area = areas.includes(focus) ? focus : ''
  const plates = areas.flatMap((name) => files.filter((f) => f.area === name)).map((f) => ({ id: f.path, name: base(f.path), area: f.area, size: Math.max(12, f.lines), state: f.state === 'working' ? (f.checks ? 'checked' : 'bare') : f.state }))
  const picked = facts.by_path.get(chosen)
  const wired = (facts.near.get(chosen) ?? []).slice(0, 10).map((n) => n.path)
  const open = bugs.filter((b) => b.kind === 'open' || b.kind === 'ready')
  const fixed = bugs.filter((b) => b.kind === 'fixed')
  const seen = files.filter((f) => f.checks > 0).length
  const real = bugs.filter((b) => b.kind !== 'quiet')
  const day = now - 86_400_000
  const hours = Array.from({ length: 24 }, (_, k) => {
    const from = day + k * 3_600_000
    const ended = runs.filter((r) => r.finished_ms && r.finished_ms >= from && r.finished_ms < from + 3_600_000)
    const within = (ms: number) => ms >= from && ms < from + 3_600_000
    return { name: time(from), parts: [{ value: ended.filter((r) => r.outcome === 'no_finding').length, tone: 'hull-dim' }, { value: real.filter((b) => within(b.first_ms)).length, tone: 'breach' }, { value: fixed.filter((b) => within(b.fixed_ms)).length, tone: 'sealed' }] }
  })
  const purse = limits(yard)
  const latest = runs.flatMap((run) => run.steps.map((step, k) => ({ run, step, k, at: step.started_ms + (step.ms ?? 0) })))
    .filter((e) => e.step.ms !== null && e.step.action !== 'baseline' && !['error', 'interrupted', 'reconciled'].includes(e.step.result)).sort((a, b) => b.at - a.at).slice(0, 5)
  const pick = (e: MouseEvent) => {
    const at = e.target as Element
    const plate = at.closest('[data-plate]')?.getAttribute('data-plate')
    const name = at.closest('[data-area]')?.getAttribute('data-area')
    if (name) location.hash = to_area('now', name === area ? '' : name)
    else if (plate) choose(plate === chosen ? '' : plate)
  }
  return (
    <div class="grid">
      <div class="full">
        <Panel
          title={area || yard.project} bare
          note={area ? 'Each plate is a file. Tap one to see what is known about it.' : 'Each plate is a file, sized by its lines of code. Tap a plate or an area.'}
          end={area ? <a class="link" href="#/now"><Words kind="small" firm>Whole ship</Words></a> : undefined}
        >
          {files.length > 0 ? (
            <div class="ship" onClick={pick}><Hull turn={narrow ? 'up' : 'across'} plates={plates} held={facts.going.map((r) => r.file)} working={facts.going.length > 0} focus={area} chosen={chosen} wires={wired} text={narrow ? 13 : Math.max(13, (13 * 1120) / (Math.min(innerWidth, 1440) - 48))} /></div>
          ) : (
            <Empty title="Reading the code" body="The ship is drawn once every file has been measured." />
          )}
          {picked ? (
            <div class="picked"><Panel title="" note=""><Row last href={to_file(picked.path)} title={base(picked.path)} note={`${many(picked.lines, 'line')} in ${picked.area}, ${picked.checks ? `checked ${ago(picked.checked_ms, now)}` : 'not checked yet'}${wired.length ? `, cabled to the ${wired.length === 1 ? 'file' : `${wired.length} files`} it works with most` : ''}`} end={<State kind={kinds[picked.state] ?? 'bare'} word={picked.state === 'open' ? many(picked.open, 'open bug') : ''} />} /></Panel></div>
          ) : (
            <Key />
          )}
        </Panel>
      </div>
      <div class="half">
        <Panel title="Working now" note="The seven steps a file goes through, from reading to merging a fix."><Going facts={facts} /></Panel>
      </div>
      <div class="half">
        <Panel title="So far" note="Bugs are counted once each, however often Symbiote meets them.">
          <div class="figures">
            <Figure hero tone="breach" value={String(open.length)} label="bugs open" href="#/bugs/open" />
            <Figure hero value={String(fixed.length)} label="bugs fixed" href="#/bugs/fixed" />
            <Figure hero value={files.length ? `${Math.round((100 * seen) / files.length)}%` : ''} label="of files checked" href="#/code" />
          </div>
          {purse.cap > 0 && <Meter label="Spent on models today" value={`${money(purse.spent)} of ${money(purse.cap)}`} share={purse.spent / purse.cap} />}
          {purse.machines_max > 0 && <Meter label="Test machines running" value={`${purse.machines} of ${purse.machines_max}`} share={purse.machines / purse.machines_max} />}
        </Panel>
      </div>
      <div class="half">
        <Panel title="Last 24 hours" note="For each hour: files read with nothing found, new bugs, and bugs fixed.">
          <Probe count={24}>{(at) => <Columns columns={hours} at={at} height={narrow ? 150 : 230} names={[{ name: 'Nothing found', tone: 'hull-dim' }, { name: 'New bugs', tone: 'breach' }, { name: 'Bugs fixed', tone: 'sealed' }]} />}</Probe>
        </Panel>
      </div>
      <div class="half">
        <Panel title="Latest" note="Newest first. Tap one for the whole run.">
          <div>
            {latest.map((e, k) => {
              const said = event(e.run, e.step, e.k, null)
              const bug = bugs.find((b) => b.runs.includes(e.run))
              return <a key={`${e.run.id}-${e.k}`} class="plain" data-press="" href={bug && answered(e.run) ? to_bug(bug.id) : to_run(e.run.id)}><Event title={said.title} body={e.step.action === 'hunt' && e.step.result === 'no_finding' ? '' : base(e.run.file)} tone={said.tone} when={time(e.at)} took="" last={k === latest.length - 1} /></a>
            })}
          </div>
        </Panel>
      </div>
    </div>
  )
}
