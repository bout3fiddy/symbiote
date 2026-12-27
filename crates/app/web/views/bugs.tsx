import { useMemo, useState } from 'preact/hooks'
import type { Bug, Facts } from '../facts'
import { ago, base, cost, disagree, ending, gap, is_lost, many, money, span, spent, track, tries, useful, won } from '../facts'
import { Head } from '../head'
import type { Claim } from '../health'
import { bugs_by } from '../health'
import { to_file, to_run, to_view } from '../links'
import { Choice, Columns, Empty, Event, Figure, Panel, Prose, Row, State, Steps, Words } from '../parts'
import { Probe } from '../probe'
import { event, proof_of } from '../story'
import { short, told as prose } from '../text'
import { RuleRows, Unread, use_rules } from './invariants'
import { BugRows, CodeOf, day_name, use_told } from './shared'

const lists = [['open', 'Open'], ['claimed', 'Not yet proven'], ['ready', 'Fix ready'], ['fixed', 'Fixed'], ['quiet', 'Dismissed']] as const

function ClaimRows({ claims, facts, now }: { claims: Claim[]; facts: Facts; now: number }) {
  const place = (path: string) => (path ? `${base(path)}${facts.by_path.has(path) ? ` in ${facts.by_path.get(path)!.area}` : ''}` : 'No file yet')
  return <div class="list">{claims.map((c, k) => <Row key={c.id} title={short(c.title, 140)} note={`${place(c.file)}, found ${ago(c.found_ms, now)}`} end={<State kind={c.severity} />} last={k === claims.length - 1} />)}</div>
}

export function Bugs({ facts, kind, now }: { facts: Facts; kind: string; now: number }) {
  const [more, grow] = useState(14)
  const at = lists.find(([id]) => id === kind) ?? lists[0]
  const shown = facts.bugs.filter((b) => b.kind === at[0]).sort((a, b) => (at[0] === 'fixed' ? b.fixed_ms - a.fixed_ms : b.first_ms - a.first_ms))
  const claims = useMemo(() => bugs_by(facts, now).claims, [facts])
  const size = at[0] === 'claimed' ? claims.length : shown.length
  const real = facts.bugs.filter((b) => b.kind !== 'quiet')
  const first = Math.min(now, ...real.map((b) => b.first_ms))
  const count = Math.min(30, Math.round((new Date(now).setHours(0, 0, 0, 0) - new Date(first).setHours(0, 0, 0, 0)) / 86_400_000) + 1)
  const key = (ms: number) => new Date(ms).toLocaleDateString('sv-SE')
  const days = Array.from({ length: count }, (_, k) => key(now - (count - 1 - k) * 86_400_000))
  const columns = days.map((day) => ({ name: day_name(day), parts: [{ value: real.filter((b) => key(b.first_ms) === day).length, tone: 'bug' }, { value: real.filter((b) => b.fixed_ms && key(b.fixed_ms) === day).length, tone: 'fixed' }] }))
  return (
    <>
    <Head title="Bugs" note="A bug is open once a failing test has shown it is real." bugs={is_lost(facts.yard) ? 'Not known right now' : many(facts.bugs.filter((b) => b.kind === 'open' || b.kind === 'ready').length, 'open bug')} />
    <div class="grid">
      <div class="wide">
        <Panel title="" note="">
          <Choice options={lists.map(([, name]) => name)} value={at[1]} hrefs={lists.map(([id]) => to_view(`bugs/${id}`))} counts={lists.map(([id]) => (id === 'claimed' ? claims.length : facts.bugs.filter((b) => b.kind === id).length))} />
          {at[0] === 'ready' && size > 0 && !facts.yard.automatic && <Words kind="small" tone="quiet">`symbiote next` hands one out, `symbiote done` closes it.</Words>}
          {at[0] === 'claimed' && size > 0 ? <ClaimRows claims={claims.slice(0, more)} facts={facts} now={now} /> : size ? <BugRows bugs={shown.slice(0, more)} now={now} area_of={(path) => facts.by_path.get(path)?.area ?? ''} /> : <Empty title={is_lost(facts.yard) ? 'Not known right now' : 'None here'} body="Bugs move between these lists as Symbiote works on them." />}
          {size > more && <button class="more" onClick={() => grow(more + 20)}><Words kind="small" firm>{`Show more of ${size}`}</Words></button>}
        </Panel>
      </div>
      <div class="side">
        <Panel title="Found and fixed" note="Real bugs by day.">
          <Probe count={count}>{(k) => <Columns beside at={k} height={160} columns={columns} names={[{ name: 'Found', tone: 'bug' }, { name: 'Fixed', tone: 'fixed' }]} />}</Probe>
        </Panel>
      </div>
    </div>
    </>
  )
}

const ends: Record<string, string> = { [gap]: 'The merged fix was marked wrong later', [disagree]: 'Two sources of the project disagree', 'Fix outdated': 'The project changed before a fix was merged' }

function Why({ facts, bug, now }: { facts: Facts; bug: Bug; now: number }) {
  const last = bug.runs.findLast((r) => r.end.bug?.[1] === bug.word) ?? bug.runs.at(-1)!
  const told = use_told(last)
  const lost = last.steps.findLastIndex((s) => (!won(s) && useful(s)) || s.action === 'publish')
  const k = lost < 0 ? last.steps.length - 1 : lost
  const heard = event(last, last.steps[k]!, k, told ?? null)
  const title = ends[bug.word] ?? (last.steps[k]!.action === 'publish' && heard.tone === 'good' ? 'The fix passed, but it was not merged' : heard.title)
  const written = bug.runs.flatMap(tries).filter((s) => s.action === 'repair' && s.result === 'proposed').length
  const row = bug.runs.findLast((r) => r.row)?.row
  const next = bug.word === disagree ? ['A person has to decide', 'Tell an agent whether this is a bug. Symbiote then fixes it, or leaves it alone.']
    : is_lost(facts.yard) ? ['Not known whether Symbiote goes on', 'It cannot read its records right now.']
    : facts.yard.rows.some((each) => each.id === row && !each.is_over) ? ['Symbiote goes on with it', 'It waits for its turn.']
    : ['Symbiote has stopped trying', 'It starts again once the bug is reported again with `symbiote bug`.']
  return (
    <Panel title="Why it is still open" note={written ? `Symbiote wrote ${many(written, 'fix', 'fixes')}, and ${written === 1 ? 'it did not hold' : 'none held'}.` : ''}>
      <div>
        <Event title={title} body={ends[bug.word] ? '' : short(heard.body.find((each) => each.text)?.text ?? '', 260)} when={ago(last.finished_ms ?? last.started_ms, now).replace(' ago', '')} took="" />
        <Event title={next[0]!} body={next[1]!} when="" took="" tone="dim" last />
      </div>
    </Panel>
  )
}

export function BugView({ facts, id, now }: { facts: Facts; id: number; now: number }) {
  const [view, turn] = useState('The code')
  const bug = facts.bugs.find((b) => b.id === id)
  const best = bug?.runs.findLast((r) => r.end.kind === 'fixed') ?? bug?.runs.findLast((r) => r.story) ?? bug?.runs.at(-1)
  const told = use_told(best)
  const found = use_rules(facts)
  const broken = found?.rules.filter((r) => r.flaws.some((f) => f.known?.id === id)) ?? []
  if (!bug || !best) return <Empty title="That bug is not here" body="It may have been renamed by a later run." />
  const place = facts.by_path.get(bug.file)
  const going = facts.yard.active.includes(best.id)
  const full = told ? proof_of(told).proof.claim?.claim ?? '' : ''
  return (
    <>
    <Head title={bug.title} back="Bugs" to={to_view(`bugs/${bug.kind}`)} live={going} note={`${base(bug.file)}${place ? ` in ${place.area}` : ''}`} />
    <div class="grid">
      <div class="full">
        <State kind={bug.kind} word={bug.word} />
        <div class="read"><Prose blocks={prose(full || bug.story, 420)} /></div>
        <div class="figures">
          <Figure value={bug.kind === 'fixed' ? span(bug.fixed_ms - bug.first_ms) : span(now - bug.first_ms)} label={bug.kind === 'fixed' ? 'from found to fixed' : 'since found'} />
          <Figure value={String(bug.runs.length)} label={bug.runs.length === 1 ? 'try' : 'tries'} />
          <Figure value={money(cost(bug))} label="spent" />
          {bug.severity && <Figure value={bug.severity} label="severity" />}
        </div>
      </div>
      <div class="wide">
        {bug.kind === 'open' && !bug.runs.some((r) => facts.yard.active.includes(r.id)) && <Why facts={facts} bug={bug} now={now} />}
        <Panel title="Proof" note="">
          <div onClick={(e) => {
            const name = (e.target as Element).closest('a')?.getAttribute('layer-name')
            if (name) turn(name)
          }}><Choice options={['The code', 'The test', 'The fix']} value={view} hrefs={[]} /></div>
          {told === undefined ? <div class="wait" /> : told ? <CodeOf run={best} told={told} view={view} /> : <Empty title="The proof is gone" body="Symbiote no longer keeps the record of this run." />}
        </Panel>
      </div>
      <div class="side">
        <Panel title="How far it got" note="The furthest run."><Steps states={track(best, going)} /></Panel>
        {(found === null || broken.length > 0) && <Panel title="What must hold" note="The invariant this bug was found for.">{found ? <RuleRows rules={broken} note={(r) => r.behaviour?.words ?? ''} /> : <Unread />}</Panel>}
        <Panel title="Where" note=""><Row last href={to_file(bug.file)} title={base(bug.file)} note={place ? `${place.area}, risk ${place.risk}` : 'No longer in the project'} end={<State kind={!place || place.state === 'bare' ? 'bare' : place.open ? 'open' : place.fixed ? 'fixed' : 'checked'} word={place?.open ? many(place.open, 'open bug') : place ? '' : 'Gone'} />} /></Panel>
        <Panel title="Tries" note="Newest first.">
          <div class="list">{[...bug.runs].reverse().map((r, k) => <Row key={r.id} href={to_run(r.id)} title={ending(r, facts.yard.active.includes(r.id))} note={ago(r.finished_ms ?? r.started_ms, now)} end={<Words kind="small" tone="quiet">{money(spent(r))}</Words>} last={k === bug.runs.length - 1} />)}</div>
        </Panel>
      </div>
    </div>
    </>
  )
}
