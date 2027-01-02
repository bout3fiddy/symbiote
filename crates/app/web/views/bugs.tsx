import { useMemo, useState } from 'preact/hooks'
import type { Bug, Facts } from '../facts'
import { ago, bug_at, date, disagree, gap, is_lost, many, time, tries, useful, won, wrote } from '../facts'
import { Head } from '../head'
import { bugs_by, pile_names, piles, resting, severities, stands_of } from '../health'
import { use_told } from '../known'
import { to_view } from '../links'
import { Choice, Columns, Empty, Event, Panel, State, Words } from '../parts'
import { Probe } from '../probe'
import { event } from '../story'
import { short } from '../text'
import { Case } from './case'
import { BugRows, day_name, OpenPiles, OpenRows } from './shared'

const lists = [['open', 'Open'], ['claimed', 'Not yet proven'], ['ready', 'Fix ready'], ['fixed', 'Fixed'], ['quiet', 'Dismissed']] as const

export function Bugs({ facts, kind, now, narrow }: { facts: Facts; kind: string; now: number; narrow: boolean }) {
  const [more, grow] = useState(narrow ? 5 : 14)
  const at = lists.find(([id]) => id === kind) ?? (piles.includes(kind) ? ([kind, pile_names[kind]!] as const) : lists[0])
  const shown = facts.bugs.filter((b) => b.kind === at[0]).sort((a, b) => (at[0] === 'fixed' ? b.fixed_ms - a.fixed_ms : b.first_ms - a.first_ms))
  const stands = useMemo(() => stands_of(facts, bugs_by(facts, now), now), [facts, now])
  const claims = stands.filter((bug) => !bug.is_proven)
  const pile = at[0] === 'claimed' ? claims : piles.includes(at[0]) ? stands.filter((bug) => bug.step === at[0]).sort((a, b) => (at[0] === resting ? (a.until_ms ?? 0) - (b.until_ms ?? 0) : 0)) : null
  const size = (pile ?? shown).length
  const real = facts.bugs.filter((b) => b.kind !== 'quiet')
  const first = Math.min(now, ...real.map((b) => b.first_ms))
  const count = Math.min(30, Math.round((new Date(now).setHours(0, 0, 0, 0) - new Date(first).setHours(0, 0, 0, 0)) / 86_400_000) + 1)
  const key = (ms: number) => new Date(ms).toLocaleDateString('sv-SE')
  const days = Array.from({ length: count }, (_, k) => key(now - (count - 1 - k) * 86_400_000))
  const columns = days.map((day) => ({ name: day_name(day), parts: [{ value: real.filter((b) => key(b.first_ms) === day).length, tone: 'bug' }, { value: real.filter((b) => b.fixed_ms && key(b.fixed_ms) === day).length, tone: 'fixed' }] }))
  return (
    <>
    <Head title="Bugs" note="" bugs={is_lost(facts.yard) ? 'Not known right now' : many(facts.bugs.filter((b) => b.kind === 'open' || b.kind === 'ready').length, 'open bug')} />
    <div class="grid">
      {!is_lost(facts.yard) && stands.length > 0 && <div class="full"><OpenPiles key={at[0]} facts={facts} stands={stands} now={now} chosen={at[0]}>{severities.map((each) => <State key={each} kind={each} />)}<State kind="claimed" /></OpenPiles></div>}
      <div class="wide">
        <Panel title="" note="">
          <Choice options={lists.map(([, name]) => name)} value={at[1]} hrefs={lists.map(([id]) => to_view(`bugs/${id}`))} counts={lists.map(([id]) => (id === 'claimed' ? claims.length : facts.bugs.filter((b) => b.kind === id).length))} />
          {at[0] === 'ready' && size > 0 && !facts.yard.automatic && <Words kind="small" tone="quiet">`symbiote next` hands one out, `symbiote done` closes it.</Words>}
          {pile && size > 0 ? <OpenRows bugs={pile.slice(0, more)} facts={facts} now={now} /> : size ? <BugRows bugs={shown.slice(0, more)} now={now} area_of={(path) => facts.by_path.get(path)?.area ?? ''} /> : <Empty title={is_lost(facts.yard) ? 'Not known right now' : 'None here'} body="" />}
          {size > more && <button class="more" onClick={() => grow(more + 20)}><Words kind="small" firm>{`Show more of ${size}`}</Words></button>}
        </Panel>
      </div>
      <div class="side">
        <Panel title="Found and fixed" note="">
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
  const written = bug.runs.flatMap(tries).filter(wrote).length
  const rests_ms = (bug.row ? facts.rests.get(bug.row.id) : bug.rests_until_ms) ?? 0
  const next = bug.word === disagree ? ['A person has to decide', 'Tell an agent whether this is a bug. Symbiote then fixes it, or leaves it alone.']
    : is_lost(facts.yard) ? ['Not known whether Symbiote goes on', 'It cannot read its records right now.']
    : rests_ms > now ? ['Symbiote lets it rest', `It goes on with it on ${date(rests_ms)} at ${time(rests_ms)}.`]
    : bug.row ? ['Symbiote goes on with it', 'It waits for its turn.']
    : rests_ms ? ['Symbiote lets it rest', 'It runs the test again soon.']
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
  const bug = bug_at(facts.bugs, id)
  if (!bug) return <Empty title="That bug is not here" body="" />
  const is_going = bug.runs.some((r) => facts.yard.active.includes(r.id))
  return (
    <>
    <Head title={bug.title} back="Bugs" to={to_view(`bugs/${bug.kind}`)} live={is_going} note="" />
    <div class="grid">
      <div class="full"><Case facts={facts} bug={bug} now={now} /></div>
      {bug.kind === 'open' && !is_going && <div class="full"><Why facts={facts} bug={bug} now={now} /></div>}
    </div>
    </>
  )
}
