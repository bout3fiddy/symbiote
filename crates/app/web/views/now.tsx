import type { ComponentChildren } from 'preact'
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { action_of, answered, base, file_of, limits, many, money, order, since, span, stage_means, stage_of, step_names, time, track } from '../facts'
import { Elsewhere, Moving, workers_of } from '../crew'
import { Head } from '../head'
import { to_area, to_inside, to_run, to_view } from '../links'
import { Area, Columns, Empty, Event, Job, Key, Meter, Panel, Stage, Uses, Words } from '../parts'
import { Probe } from '../probe'
import { useClock } from '../store'
import { event } from '../story'
import { files_in, Whole, Wide } from '../whole'
import { use_live } from '../live'
import { said_of } from '../moves'
import { InCode } from './edits'
import { use_rules } from './invariants'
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
  const lives = use_live(facts)
  const found = use_rules(facts)
  const by_look = useMemo(() => new Map((found?.rules ?? []).flatMap((rule) => rule.looks.map((look) => [look.id, rule.words] as const))), [found])
  const now = useClock(facts.going.length > 0)
  const place = (file: string) => order.indexOf(action_of(facts.going.find((r) => r.file === file)!))
  const shown = facts.going.filter((r) => !area || facts.by_path.get(r.file)?.area === area).sort((a, b) => place(b.file) - place(a.file) || a.id - b.id)
  if (shown.length === 0) return <Empty title={area ? 'No file here is being worked on' : 'No file is being worked on'} body="The next one shows here as soon as it starts." mood="asleep" />
  const some = long && !is_all ? shown.slice(0, jobs_first) : shown
  return <><Jobs>{some.map((run) => {
    const live = lives.get(run.id)
    const rule = by_look.get(run.about ?? 0)
    return <Job key={run.id} seed={run.id} href={to_inside('run', run.id)} file={file_of(run)} stage={stage_of(run)} time={span(now - since(run))} states={track(run, true)} doing={live ? said_of(live.now) : rule ? `Trying to break: ${rule}` : ''} />
  })}</Jobs>{long && shown.length > jobs_first && <button class="more" onClick={() => open(!is_all)}><Words kind="small" firm>{is_all ? 'Show fewer' : `Show all ${shown.length} files`}</Words></button>}</>
}

export function Top({ facts, area, open, wide }: { facts: Facts; area: string; open: number; wide: boolean }) {
  const { going, learning, yard } = facts
  const preparing = area ? 0 : learning.length
  const busy = area ? going.filter((r) => facts.by_path.get(r.file)?.area === area).length : going.length
  const live = order.map((action) => going.filter((r) => action_of(r) === action).length)
  return (
    <Head title={area || `${yard.project}, live`} back={area ? 'Everything' : ''} to={to_view('now')} count={busy + preparing ? `${many(busy + preparing, 'agent')} active` : ''} note={busy + preparing ? [...(busy ? [`${busy} on ${busy === 1 ? 'a file' : 'files'}`] : []), ...(preparing ? [`${preparing} preparing`] : [])].join(', ') : 'No agents active'} bugs={open ? many(open, 'open bug') : 'No open bugs'} crowd={!wide && !area}>
      {wide && !area && <div class="stages">{order.map((action, k) => <Stage key={action} name={step_names[action]!} means={stage_means[action]!} count={live[k]!} follows={k > 0 && (live[k]! > 0) === (live[k - 1]! > 0)} />)}</div>}
    </Head>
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
  const { tabs, shows } = use_tabs('now', ['Rules', ...(facts.going.length ? ['Agents'] : []), 'Files', 'Activity'], narrow && !area)
  const here = open.filter((b) => !area || facts.by_path.get(b.file)?.area === area).length
  return (
    <>
    <Top facts={facts} area={area} open={here} wide={size >= 1100} />
    <div class="grid">
      {tabs}
      {!area && shows('Rules') && <Promises facts={facts} narrow={narrow} />}
      {!area && shows('Agents') && <InCode facts={facts} narrow={narrow} />}
      {!area && shows('Files') && <div class="full title ruled opens"><div><Words kind="title">The code</Words><Words kind="small" tone="quiet">Each agent stands on the file it has open. Press one to look over its shoulder.</Words></div></div>}
      {shows('Files') && <div class="map">
        {files.length > 0 ? (
          <div class="tiles" onClick={pick}><Moving facts={facts} workers={workers} small={narrow && !area}><Wide>{(wide) => area ? <Area named={false} name={area} bugs={0} files={files_in(facts, area)} wide={wide} tall={narrow ? 380 : 560} /> : <Whole facts={facts} wide={wide} />}</Wide></Moving></div>
        ) : (
          <Empty title="Reading the code" body="The map is drawn once every file has been measured." />
        )}
        {!area && <Elsewhere facts={facts} />}
        <div class="under"><Key />{!area && !narrow && <Words kind="small" tone="quiet">Each block is a file. An arrow points to what an area uses most.</Words>}</div>
      </div>}
      {shows('Files') && <div class="beside"><div class="held">
        <Panel bare title="Being worked on" note="The bar shows how far each file has come."><Going facts={facts} area={area} long={size < 1000} /></Panel>
        {area && <Panel bare title="How it connects" note="A link is one file using another."><Linked facts={facts} area={area} /></Panel>}
      </div></div>}
      {shows('Activity') && <div class="third">
        <Panel title="Last 24 hours" note="For each hour: files read with nothing found, new bugs, and bugs fixed.">
          <Probe count={24}>{(at) => <Columns columns={hours} at={at} height={narrow ? 150 : 200} names={[{ name: 'Nothing found', tone: 'dim' }, { name: 'New bugs', tone: 'bug' }, { name: 'Bugs fixed', tone: 'good' }]} />}</Probe>
          {purse.cap > 0 && <Meter label="Spent on models today" value={`${money(purse.spent)} of ${money(purse.cap)}`} share={purse.spent / purse.cap} />}
          {purse.machines_max > 0 && <Meter label="Test machines running" value={`${purse.machines} of ${purse.machines_max}`} share={purse.machines / purse.machines_max} />}
        </Panel>
      </div>}
      {shows('Activity') && <div class="third">
        <Panel title="Latest" note="Newest first. Tap one for the whole run.">
          <div>
            {latest.map((e, k) => {
              const said = event(e.run, e.step, e.k, null)
              const bug = bugs.find((b) => b.runs.includes(e.run))
              return <a key={`${e.run.id}-${e.k}`} class="plain" data-press="" href={bug && answered(e.run) ? to_inside('bug', bug.id) : to_run(e.run.id)}><Event title={said.title} body={e.run.file === '.' || said.title.includes(base(e.run.file)) ? '' : base(e.run.file)} tone={said.tone} when={time(e.at)} took="" last={k === latest.length - 1} /></a>
            })}
          </div>
        </Panel>
      </div>}
    </div>
    </>
  )
}
