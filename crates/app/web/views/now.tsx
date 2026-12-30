import type { ComponentChildren } from 'preact'
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { action_of, answered, base, file_of, limits, many, money, order, since, span, stage_of, time, track } from '../facts'
import { Elsewhere, Moving, workers_of } from '../crew'
import { Head } from '../head'
import { to_area, to_inside, to_run, to_view } from '../links'
import { Area, Columns, Empty, Event, Job, Key, Meter, Panel, Uses, Words } from '../parts'
import { Probe } from '../probe'
import { useClock } from '../store'
import { event } from '../story'
import { files_in, Whole, Wide } from '../whole'
import { InCode } from './edits'
import { Pipeline } from './pipeline'
import { Promises } from './promises'
import { use_tabs } from '../tabbed'

const jobs_first = 5

function Jobs({ children }: { children: ComponentChildren }) {
  const list = useRef<HTMLDivElement>(null)
  const [below, count] = useState(0)
  const read = () => {
    const end = list.current!.getBoundingClientRect().bottom
    count([...list.current!.children].filter((each) => each.getBoundingClientRect().bottom > end + 12).length)
  }
  useLayoutEffect(read)
  useEffect(() => {
    addEventListener('resize', read)
    return () => removeEventListener('resize', read)
  }, [])
  return <><div class="jobs" ref={list} onScroll={read}>{children}</div>{below > 0 && <Words kind="small" firm tone="quiet">{`${below} more below`}</Words>}</>
}

function Going({ facts, area, long }: { facts: Facts; area: string; long: boolean }) {
  const [is_all, open] = useState(false)
  const now = useClock(facts.going.length > 0)
  const place = (file: string) => order.indexOf(action_of(facts.going.find((r) => r.file === file)!))
  const shown = facts.going.filter((r) => !area || facts.by_path.get(r.file)?.area === area).sort((a, b) => place(b.file) - place(a.file) || a.id - b.id)
  if (shown.length === 0) return <Empty title={area ? 'No file here is being worked on' : 'No file is being worked on'} body="" mood="asleep" />
  const some = long && !is_all ? shown.slice(0, jobs_first) : shown
  return <><Jobs>{some.map((run) => <Job key={run.id} seed={run.id} href={to_inside('run', run.id)} file={file_of(run)} stage={stage_of(run)} time={span(now - since(run))} states={track(run, true)} doing="" />)}</Jobs>{long && shown.length > jobs_first && <button class="more" onClick={() => open(!is_all)}><Words kind="small" firm>{is_all ? 'Show fewer' : `Show all ${shown.length} files`}</Words></button>}</>
}

export function Top({ facts, area, open }: { facts: Facts; area: string; open: number }) {
  const { going, learning, yard } = facts
  const preparing = area ? 0 : learning.length
  const busy = area ? going.filter((r) => facts.by_path.get(r.file)?.area === area).length : going.length
  return (
    <Head title={area || `${yard.project}`} back={area ? 'Everything' : ''} to={to_view('now')} count={busy + preparing ? `${many(busy + preparing, 'agent')}` : ''} note={busy + preparing ? '' : 'No agents'} bugs={open ? many(open, 'open bug') : 'No open bugs'} crowd={false} />
  )
}

function Linked({ facts, area }: { facts: Facts; area: string }) {
  const kind = (name: string) => (facts.stations.find((s) => s.name === name)?.open ? 'open' : 'checked')
  const item = (name: string, count: number) => ({ name, note: many(count, 'link'), state: kind(name), href: to_area('now', name) })
  const before = facts.uses.filter((u) => u.to === area).slice(0, 5).map((u) => item(u.from, u.count))
  const after = facts.uses.filter((u) => u.from === area).slice(0, 5).map((u) => item(u.to, u.count))
  return <Uses name={area} before={before} after={after} stacked />
}

export function Now({ facts, focus, size }: { facts: Facts; focus: string; size: number }) {
  const now = useClock(false)
  const narrow = size < 700
  const { files, bugs, runs, yard, areas } = facts
  const area = areas.includes(focus) ? focus : ''
  const open = bugs.filter((b) => b.kind === 'open' || b.kind === 'ready')
  const fixed = bugs.filter((b) => b.kind === 'fixed')
  const real = bugs.filter((b) => b.kind !== 'quiet')
  const day = now - 86_400_000
  const hours = Array.from({ length: 24 }, (_, k) => {
    const from = day + k * 3_600_000
    const ended = runs.filter((r) => r.finished_ms && r.finished_ms >= from && r.finished_ms < from + 3_600_000)
    const within = (ms: number) => ms >= from && ms < from + 3_600_000
    return { name: time(from), parts: [{ value: ended.filter((r) => r.end.kind === 'clean').length, tone: 'dim' }, { value: real.filter((b) => within(b.first_ms)).length, tone: 'bug' }, { value: fixed.filter((b) => within(b.fixed_ms)).length, tone: 'good' }] }
  })
  const workers = useMemo(() => workers_of(facts), [facts])
  const purse = limits(yard)
  const latest = facts.every.flatMap((run) => run.steps.map((step, k) => ({ run, step, k, at: step.started_ms + (step.ms ?? 0) })))
    .filter((e) => e.step.ms !== null && e.step.action !== 'baseline' && !['error', 'interrupted', 'reconciled'].includes(e.step.result)).sort((a, b) => b.at - a.at)
    .filter((e, k, all) => !k || e.run.file !== all[k - 1]!.run.file || e.step.action !== all[k - 1]!.step.action).slice(0, 5)
  const pick = (e: MouseEvent) => {
    const at = e.target as Element
    const file = at.closest('[data-file]')?.getAttribute('data-file') ?? ''
    const name = at.closest('[data-area]')?.getAttribute('data-area') ?? facts.by_path.get(file)?.area ?? ''
    if (narrow && !area && name) location.hash = to_area('now', name)
    else if (file) location.hash = to_inside('file', file)
    else if (name && name !== area) location.hash = to_area('now', name)
  }
  const { tabs, shows } = use_tabs('now', ['Pipeline', ...(facts.going.length ? ['Agents'] : []), 'Files', 'Rules', 'Activity'], narrow && !area)
  const here = open.filter((b) => !area || facts.by_path.get(b.file)?.area === area).length
  const is_line = !area && size >= 780
  const chart = (ids: number[] | null, lit: string[], at = '', does = '') => <div class="map">
        {files.length > 0 ? (
          <div class="tiles" onClick={pick}><Moving facts={facts} workers={workers.filter(({ id }) => !ids || ids.includes(id)).map((each) => (at ? { ...each, file: at, does: does || each.does, wears: each.does, is_held: true } : { ...each, is_held: !lit.length }))} small={narrow && !area}><Wide>{(wide) => area ? <Area named={false} name={area} bugs={0} files={files_in(facts, area)} wide={wide} tall={narrow ? 380 : 560} /> : <Whole facts={facts} wide={wide} lit={lit} />}</Wide></Moving></div>
        ) : (
          <Empty title="Reading the code" body="" />
        )}
        {!area && !is_line && <Elsewhere facts={facts} />}
        <div class="under"><Key /></div>
      </div>
  const day_panel = <Panel title="Last 24 hours" note="">
          <Probe count={24}>{(at) => <Columns columns={hours} at={at} height={narrow ? 150 : 200} names={[{ name: 'Nothing found', tone: 'dim' }, { name: 'New bugs', tone: 'bug' }, { name: 'Bugs fixed', tone: 'good' }]} />}</Probe>
          {purse.cap > 0 && <Meter label="Spent today" value={`${money(purse.spent)} of ${money(purse.cap)}`} share={purse.spent / purse.cap} />}
          {purse.machines_max > 0 && <Meter label="Test machines running" value={`${purse.machines} of ${purse.machines_max}`} share={purse.machines / purse.machines_max} />}
        </Panel>
  const latest_panel = <Panel title="Latest" note="">
          <div>
            {latest.map((e, k) => {
              const said = event(e.run, e.step, e.k, null)
              const bug = bugs.find((b) => b.runs.includes(e.run))
              return <a key={`${e.run.id}-${e.k}`} class="plain" data-press="" href={bug && answered(e.run) ? to_inside('bug', bug.id) : to_run(e.run.id)}><Event title={said.title} body={e.run.file === '.' || said.title.includes(base(e.run.file)) ? '' : base(e.run.file)} tone={said.tone} when={time(e.at)} took="" last={k === latest.length - 1} /></a>
            })}
          </div>
        </Panel>
  const ends = {
    hunt: <Promises facts={facts} narrow={narrow} />,
    publish: <div class="pair"><div data-twig="">{day_panel}</div><div data-twig="">{latest_panel}</div></div>,
  }
  if (is_line) return <div class="grid"><Pipeline facts={facts} now={now} narrow={false} ends={ends} chart={chart} /></div>
  return (
    <>
    <Top facts={facts} area={area} open={here} />
    <div class="grid">
      {tabs}
      {!area && shows('Pipeline') && <Pipeline facts={facts} now={now} narrow={size < 780} ends={{}} chart={chart} />}
      {!area && shows('Agents') && <InCode facts={facts} narrow={narrow} />}
      {!area && shows('Files') && <div class="full title ruled opens"><Words kind="title">The code</Words></div>}
      {shows('Files') && chart(null, [])}
      {shows('Files') && <div class="beside"><div class="held">
        <Panel bare title="Being worked on" note=""><Going facts={facts} area={area} long={size < 1000} /></Panel>
        {area && <Panel bare title="How it connects" note=""><Linked facts={facts} area={area} /></Panel>}
      </div></div>}
      {!area && shows('Rules') && <Promises facts={facts} narrow={narrow} />}
      {shows('Activity') && <div class="third">
        {day_panel}
      </div>}
      {shows('Activity') && <div class="third">
        {latest_panel}
      </div>}
    </div>
    </>
  )
}
