import type { ComponentChildren } from 'preact'
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { action_of, answered, base, limits, many, money, order, since, span, stage_means, stage_of, step_names, time, track } from '../facts'
import { benches_of, Crew, workers_of } from '../crew'
import { Head } from '../head'
import { to_area, to_inside, to_run, to_view } from '../links'
import { Agent, Area, Bench, Columns, Empty, Event, Face, Job, Key, Meter, Panel, Row, Stage, Strip, Uses, Words } from '../parts'
import { Probe } from '../probe'
import { useClock } from '../store'
import { doing, event } from '../story'
import { short } from '../text'
import { files_in, Whole, Wide } from '../whole'
import { Sides, use_rules } from './invariants'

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

function Going({ facts, area }: { facts: Facts; area: string }) {
  const learning = area ? [] : facts.learning
  const now = useClock(facts.going.length + learning.length > 0)
  const place = (file: string) => order.indexOf(action_of(facts.going.find((r) => r.file === file)!))
  const shown = facts.going.filter((r) => !area || facts.by_path.get(r.file)?.area === area).sort((a, b) => place(b.file) - place(a.file) || a.id - b.id)
  if (shown.length + learning.length === 0) return <Empty title={area ? 'No file here is being worked on' : 'No file is being worked on'} body="The next one shows here as soon as it starts." mood="asleep" />
  return <Jobs>{shown.map((run) => <Job key={run.id} seed={run.id} href={to_run(run.id)} file={base(run.file)} stage={stage_of(run)} time={span(now - since(run))} states={track(run, true)} />)}{learning.map((run, k) => <Row key={run.id} href={to_run(run.id)} lead={<Agent size={18} does="read" seed={run.id} />} title={doing(run)} note={run.file === '.' ? '' : base(run.file)} end={<Words kind="small" tone="quiet">{span(now - since(run))}</Words>} last={k === learning.length - 1} />)}</Jobs>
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

function RulesNow({ facts }: { facts: Facts }) {
  const found = use_rules(facts)
  const rules = (found?.rules ?? []).filter((rule) => rule.kind !== 'quiet' && rule.behaviour?.id !== 0)
  const of = (...kinds: string[]) => rules.filter((rule) => kinds.includes(rule.kind))
  const broken = of('open')
  const share = (list: unknown[]) => list.length / Math.max(1, rules.length)
  if (found && !rules.length) return null
  return (
    <Panel title="Rules" note="What the project must always do. A test shows each broken one.">
      <div class="told">
        <Face mood={!found ? 'bare' : broken.length ? 'bad' : of('bare').length ? 'bare' : 'good'} size={44} />
        <div><Words kind="figure">{found ? `${broken.length} broken` : '?'}</Words><Words kind="small" tone="quiet">{found ? `of ${rules.length}, ${of('working').length} being checked now` : 'Not known right now'}</Words></div>
      </div>
      <Strip parts={[{ tone: 'medium', share: share(broken) }, { tone: 'checked', share: share(of('checked', 'fixed')) }, { tone: 'bare', share: share(of('bare', 'working')) }]} />
      <div class="list">{broken.slice(0, 2).map((rule, k, all) => <Row key={rule.id} href={to_inside('rule', rule.id)} title={short(rule.words, 90)} note="" end={<span />} last={k === all.length - 1} />)}</div>
      <a class="link" href={to_view('invariants')}><Words kind="small" firm>All rules on the map</Words></a>
    </Panel>
  )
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
  const here = open.filter((b) => !area || facts.by_path.get(b.file)?.area === area).length
  return (
    <>
    <Top facts={facts} area={area} open={here} wide={size >= 1100} />
    <div class="grid">
      {!area && <div class="full"><Sides value="Files" /></div>}
      <div class="map">
        {!area && files.length > 0 && <><Words kind="small" tone="quiet">Preparing: these agents have no file on the map yet.</Words><Bench small={narrow} groups={benches_of(facts)} /></>}
        {files.length > 0 ? (
          <div class="tiles" onClick={pick}><Crew workers={workers} small={narrow && !area}><Wide>{(wide) => area ? <Area named={false} name={area} bugs={0} files={files_in(facts, area)} wide={wide} tall={narrow ? 380 : 560} /> : <Whole facts={facts} wide={wide} />}</Wide></Crew></div>
        ) : (
          <Empty title="Reading the code" body="The map is drawn once every file has been measured." />
        )}
        <div class="under"><Key />{!area && !narrow && <Words kind="small" tone="quiet">Each block is a file. An arrow points to what an area uses most.</Words>}</div>
      </div>
      <div class="beside"><div class="held">
        <Panel bare title="Being worked on" note="The bar shows how far each file has come."><Going facts={facts} area={area} /></Panel>
        {area && <Panel bare title="How it connects" note="A link is one file using another."><Linked facts={facts} area={area} /></Panel>}
      </div></div>
      <div class="third">
        <RulesNow facts={facts} />
      </div>
      <div class="third">
        <Panel title="Last 24 hours" note="For each hour: files read with nothing found, new bugs, and bugs fixed.">
          <Probe count={24}>{(at) => <Columns columns={hours} at={at} height={narrow ? 150 : 200} names={[{ name: 'Nothing found', tone: 'dim' }, { name: 'New bugs', tone: 'bug' }, { name: 'Bugs fixed', tone: 'good' }]} />}</Probe>
          {purse.cap > 0 && <Meter label="Spent on models today" value={`${money(purse.spent)} of ${money(purse.cap)}`} share={purse.spent / purse.cap} />}
          {purse.machines_max > 0 && <Meter label="Test machines running" value={`${purse.machines} of ${purse.machines_max}`} share={purse.machines / purse.machines_max} />}
        </Panel>
      </div>
      <div class="third">
        <Panel title="Latest" note="Newest first. Tap one for the whole run.">
          <div>
            {latest.map((e, k) => {
              const said = event(e.run, e.step, e.k, null)
              const bug = bugs.find((b) => b.runs.includes(e.run))
              return <a key={`${e.run.id}-${e.k}`} class="plain" data-press="" href={bug && answered(e.run) ? to_inside('bug', bug.id) : to_run(e.run.id)}><Event title={said.title} body={e.run.file === '.' || said.title.includes(base(e.run.file)) ? '' : base(e.run.file)} tone={said.tone} when={time(e.at)} took="" last={k === latest.length - 1} /></a>
            })}
          </div>
        </Panel>
      </div>
    </div>
    </>
  )
}
