import type { ComponentChildren } from 'preact'
import { useMemo, useState } from 'preact/hooks'
import type { AreaCare, Mood, Shown } from '../care'
import { areas_by, is_bad, mood_of, mood_words, reasons_of, risky, shown_of, solid, solid_words } from '../care'
import { Crew, workers_of } from '../crew'
import type { Facts } from '../facts'
import { ago, base, cost, many, money, span, stage_of, wrote, tries } from '../facts'
import { severity_of } from '../health'
import type { Inside } from '../links'
import { api, to_area, to_bug, to_file, to_inside, to_invariant, to_outside, to_run } from '../links'
import { Agent, Area, Choice, Empty, Face, Figure, Key, Meter, Prose, Row, State, Strand, Strip, Words } from '../parts'
import { Pop } from '../pop'
import { useAnswers } from '../store'
import type { Told } from '../story'
import { cites_of, proof_of } from '../story'
import { told as prose } from '../text'
import { Wide } from '../whole'
import { Every, Growth } from './growth'
import { use_rules } from './invariants'
import type { Measure } from './measures'
import { Measured, measure_titles, measures } from './measures'
import { CodeOf, use_past, use_told } from './shared'

const rows_most = 6
const cited_most = 5
const hard_least = 15
const why: Record<Mood, string> = { bad: 'What makes it red', some: 'What to watch', bare: 'Why it is not well known', good: 'What makes it green' }

function Top({ mood, title, note, end }: { mood?: Mood; title: string; note: string; end?: ComponentChildren }) {
  return (
    <div class="told">
      {mood && <Face mood={mood} size={60} />}
      <div><Words kind={title.length > 60 ? 'title' : 'figure'}>{title}</Words><Words firm tone="quiet">{note}</Words></div>
      {end}
    </div>
  )
}

const Part = ({ title, note = '', children }: { title: string; note?: string; children: ComponentChildren }) => <section class="part"><div><Words kind="title">{title}</Words>{note && <Words kind="small" tone="quiet">{note}</Words>}</div>{children}</section>
const Whole = ({ href, children }: { href: string; children: string }) => <a class="link" href={href}><Words kind="small" firm>{children}</Words></a>

export const file_state = ({ state, file }: Shown) => (is_bad(state) ? <State kind={state as 'high'} word={many(file.open, 'open bug')} /> : <State kind={state as 'checked' | 'changed' | 'bare' | 'claimed'} word={state === 'checked' ? 'Read since last change' : ''} />)

export const Marks = () => <Key><State kind="high" /><State kind="medium" /><State kind="claimed" /><State kind="checked" word="Read, nothing open" /><State kind="changed" word="Changed since read" /><State kind="bare" word="Never read" /></Key>

const reach = (e: MouseEvent) => {
  const file = (e.target as Element).closest('[data-file]')?.getAttribute('data-file')
  if (file) location.hash = to_inside('file', file)
}

function AreaIn({ facts, care, now }: { facts: Facts; care: AreaCare; now: number }) {
  const bad = risky(care.files.filter(({ state }) => is_bad(state)))
  const good = solid(care.files)
  const workers = useMemo(() => workers_of(facts), [facts])
  const uses = (from: 'from' | 'to') => facts.uses.filter((use) => use[from] === care.name).slice(0, 3).map((use) => (from === 'from' ? use.to : use.from))
  const [out, back] = [uses('from'), uses('to')]
  return (
    <>
      <Top mood={care.mood} title={care.name} note={care.said} />
      <Strip parts={care.parts} />
      <div class="tiles" onClick={reach}><Crew workers={workers}><Wide>{(wide) => <Area named={false} name={care.name} bugs={0} worst={bad[0]?.file.path ?? ''} files={care.files.map(({ file, state }) => ({ id: file.path, name: base(file.path), size: Math.max(16, file.lines), state }))} wide={wide} tall={wide < 500 ? 240 : 300} />}</Wide></Crew></div>
      <Marks />
      {bad.length > 0 && <Part title="What makes it red"><div class="list">{bad.slice(0, rows_most).map((each, k, all) => <Row key={each.file.path} href={to_inside('file', each.file.path)} title={base(each.file.path)} note={each.file.why} end={file_state(each)} last={k === all.length - 1} />)}</div></Part>}
      {good.length > 0 && <Part title="Holding up best"><div class="list">{good.slice(0, 3).map((each, k, all) => <Row key={each.file.path} href={to_inside('file', each.file.path)} title={base(each.file.path)} note={solid_words(each, now)} end={file_state(each)} last={k === all.length - 1} />)}</div></Part>}
      <div class="foot">
        <Words kind="small" tone="quiet">{[out.length ? `Uses ${out.join(', ')} most.` : '', back.length ? `Used most by ${back.join(', ')}.` : ''].join(' ')}</Words>
        <Whole href={to_area('now', care.name)}>Watch it live</Whole>
      </div>
    </>
  )
}

function Lines_of({ facts, shown, bugs }: { facts: Facts; shown: Shown; bugs: { id: number; title: string }[] }) {
  const { file, state } = shown
  const [near, point] = useState('')
  const past = use_past(file.path)
  const runs = bugs.slice(0, cited_most).flatMap(({ id }) => facts.bugs.find((bug) => bug.id === id)?.runs.findLast((run) => run.story) ?? [])
  const told = useAnswers<Told>(runs.map((run) => api('run', `id=${run.id}&at=${run.finished_ms ?? `${run.steps.length}-${run.steps.at(-1)?.result}`}`)))
  if (past === undefined || told === undefined) return <div class="wait" />
  const cited = told.flatMap((each, k) => (each ? cites_of(each.run.run.target, proof_of(each).proof.claim ?? {}).filter((cite) => cite.file === file.path).map((cite) => ({ id: `bug ${bugs[k]!.id}`, from: cite.line, to: cite.end, tone: 'bug' as const })) : []))
  const hard = (past?.functions ?? []).filter((each) => each.branches > hard_least).map((each) => ({ id: each.name, from: each.line, to: each.line + each.lines, tone: 'hard' as const }))
  const lines = Math.max(file.lines, ...cited.map((each) => each.to), ...(past?.functions ?? []).map((each) => each.line + each.lines))
  const moved = runs.some((run) => file.edited.some((ms) => ms > run.started_ms))
  const bug = bugs.find(({ id }) => near === `bug ${id}`)
  const fn = past?.functions.find(({ name }) => name === near)
  const read = (e: Event) => point((e.target as Element).closest('[data-mark]')?.getAttribute('data-mark') ?? '')
  const open = () => { if (bug) location.hash = to_inside('bug', bug.id) }
  return (
    <Part title="Where in the file" note={`From the first line to the last.${cited.length && moved ? ' Bugs are marked where they were when found.' : ''}`}>
      <div class="strand" onPointerMove={read} onPointerDown={read} onPointerLeave={() => point('')} onClick={open}>
        <Wide>{(wide) => <Strand lines={lines} marks={[...cited, ...hard]} ground={is_bad(state) || state === 'claimed' ? (file.checks ? 'changed' : 'bare') : (state as 'checked')} chosen={near} wide={wide} />}</Wide>
      </div>
      <Words kind="small" firm={near !== ''} tone={near ? 'ink' : 'quiet'}>{bug ? bug.title : fn ? `${fn.name}, ${many(fn.branches, 'path')} through ${many(fn.lines, 'line')}` : [cited.length ? 'Orange is where a bug is, press it to look.' : '', hard.length ? 'Dark is a function that is hard to test.' : ''].filter(Boolean).join(' ') || 'No bug and no hard function in it.'}</Words>
    </Part>
  )
}

function FileIn({ facts, shown, now }: { facts: Facts; shown: Shown; now: number }) {
  const { file } = shown
  const mood = mood_of(shown)
  const { bugs, said } = reasons_of(facts, shown, now)
  const [bug, hard, often] = file.risks
  const going = facts.going.find((run) => run.file === file.path)
  const known = file.checks ? `Symbiote read it ${file.checks === 1 ? 'once' : `${file.checks} times`}, last ${ago(file.checked_ms, now)}` : 'Symbiote has not read it yet'
  return (
    <>
      <Top mood={mood} title={base(file.path)} note={bugs.length ? said : `${mood_words[mood]}. ${known}.`} />
      {bugs.length > 0 && <Part title={why.bad} note="Press a bug to see the code and its proof."><div class="list">{bugs.map(({ id, title, severity }, k) => <Row key={id} href={to_inside('bug', id)} title={title} note="" end={<State kind={severity} />} last={k === bugs.length - 1} />)}</div></Part>}
      <Lines_of facts={facts} shown={shown} bugs={bugs} />
      <Part title={`Risk ${file.risk} of 100`} note={bugs.length ? 'The rest of what makes trouble likely here.' : 'What makes trouble likely here.'}>
        <div class="risks">
          <Meter label="Open bugs, up to 40" value={String(Math.round(40 * bug))} share={bug} tone="bug" />
          <Meter label="Hardest function, up to 30" value={String(Math.round(30 * hard))} share={hard} />
          <Meter label="Edits this month, up to 30" value={String(Math.round(30 * often))} share={often} />
        </div>
      </Part>
      <div class="foot">
        <Words kind="small" tone="quiet">{`${bugs.length ? `${known}. ` : ''}${file.fixed ? `${many(file.fixed, 'bug')} fixed here so far.` : ''}`}</Words>
        {going && <Whole href={to_run(going.id)}>{`Follow the agent, ${stage_of(going).toLowerCase()} stage`}</Whole>}
        <Whole href={to_file(file.path)}>Everything about this file</Whole>
      </div>
    </>
  )
}

function BugIn({ facts, id, now }: { facts: Facts; id: number; now: number }) {
  const [view, turn] = useState('The code')
  const bug = facts.bugs.find((each) => each.id === id)
  const best = bug?.runs.findLast((run) => run.end.kind === 'fixed') ?? bug?.runs.findLast((run) => run.story) ?? bug?.runs.at(-1)
  const told = use_told(best)
  if (!bug || !best) return <Empty title="That bug is not here" body="It may have been renamed by a later run." mood="asleep" />
  const written = bug.runs.flatMap(tries).filter(wrote).length
  const full = told ? proof_of(told).proof.claim?.claim ?? '' : ''
  return (
    <>
      <Top title={bug.title} note="" />
      <Key>{bug.kind !== 'fixed' && <State kind={severity_of(bug.severity)} />}<State kind={bug.kind} word={bug.word} /></Key>
      <div class="read"><Prose blocks={prose(full || bug.story, 420)} /></div>
      <div onClick={(e) => turn((e.target as Element).closest('a')?.getAttribute('layer-name') ?? view)}><Choice options={['The code', 'The test', 'The fix']} value={view} hrefs={[]} /></div>
      {told === undefined ? <div class="wait" /> : told ? <CodeOf run={best} told={told} view={view} /> : <Empty title="The proof is gone" body="Symbiote no longer keeps the record of this run." />}
      <div class="figures">
        <Figure value={bug.kind === 'fixed' ? span(bug.fixed_ms - bug.first_ms) : span(now - bug.first_ms)} label={bug.kind === 'fixed' ? 'from found to fixed' : 'since found'} />
        <Figure value={String(written)} label={written === 1 ? 'fix written' : 'fixes written'} />
        <Figure value={money(cost(bug))} label="spent" />
      </div>
      <div class="foot"><span /><Whole href={to_bug(id)}>Every try, and why it is still open</Whole></div>
    </>
  )
}

function RuleIn({ facts, id }: { facts: Facts; id: number }) {
  const found = use_rules(facts)
  const rule = found?.rules.find((each) => each.id === id)
  if (found === undefined) return <div class="wait" />
  if (!rule) return <Empty title="That rule is not here" body="It may have been taken out since." mood="asleep" />
  const broken = rule.flaws.filter(({ kind }) => kind !== 'quiet')
  return (
    <>
      <Top mood={rule.kind === 'open' ? 'bad' : ['checked', 'fixed'].includes(rule.kind) ? 'good' : 'bare'} title={rule.words} note="" />
      <Key><State kind={rule.kind} word={rule.said} /><Words kind="small" tone="quiet">{`${rule.harm} if it breaks`}</Words></Key>
      {broken.length > 0 && <Part title="What breaks it"><div class="list">{broken.map((flaw, k) => <Row key={flaw.id} href={flaw.known ? to_inside('bug', flaw.known.id) : flaw.run ? to_run(flaw.run) : ''} title={flaw.known?.title ?? flaw.words} note="" end={<State kind={flaw.kind} />} last={k === broken.length - 1} />)}</div></Part>}
      <Part title="Files that keep it"><div class="list">{rule.files.slice(0, rows_most).map((file, k, all) => <Row key={file.path} href={to_inside('file', file.path)} title={base(file.path)} note={file.why} end={<span />} last={k === all.length - 1} />)}</div></Part>
      <div class="foot"><span /><Whole href={to_invariant(id)}>Where the rule comes from, and every check</Whole></div>
    </>
  )
}

const more_titles: Record<string, [string, string]> = { ...measure_titles, growth: ['How the code grows', 'Its size, and where it is hard and busy at once.'], files: ['Every file', 'The most likely to break first.'] }

function MoreIn({ facts, id, now }: { facts: Facts; id: string; now: number }) {
  const [title, note] = more_titles[id] ?? ['Not here', '']
  return (
    <>
      <Top title={title} note={note} />
      {id === 'growth' ? <Growth facts={facts} /> : id === 'files' ? <Every facts={facts} /> : measures.includes(id as Measure) ? <Measured facts={facts} now={now} of={id as Measure} /> : null}
    </>
  )
}

export function InsideView({ facts, token, now }: { facts: Facts; token: string; now: number }) {
  const cut = token.indexOf(':')
  const [kind, id] = [token.slice(0, cut) as Inside, token.slice(cut + 1)]
  const shown = useMemo(() => shown_of(facts, now), [facts])
  const areas = useMemo(() => areas_by(facts, shown), [shown])
  const bug = kind === 'bug' ? facts.bugs.find((each) => each.id === Number(id)) : undefined
  const path = kind === 'file' ? id : bug?.file ?? ''
  const file = shown.find((each) => each.file.path === path)
  const area = kind === 'area' ? id : file?.file.area ?? ''
  const care = areas.find(({ name }) => name === area)
  const going = facts.going.find((run) => run.file === path)
  const crumbs = [
    { name: kind === 'more' && measures.includes(id as Measure) ? 'Symbiote' : kind === 'rule' ? 'Rules' : 'The code', href: to_outside() },
    ...(care ? [{ name: area, href: to_inside('area', area) }] : []),
    ...(file ? [{ name: base(path), href: to_inside('file', path) }] : []),
    ...(kind === 'bug' ? [{ name: 'Bug', href: to_inside('bug', id) }] : []),
    ...(kind === 'rule' ? [{ name: 'Rule', href: to_inside('rule', id) }] : []),
    ...(kind === 'more' ? [{ name: more_titles[id]?.[0] ?? '', href: to_inside('more', id) }] : []),
  ]
  const none = <Empty title="That is not here" body="It may have been renamed or taken out." mood="asleep" />
  return (
    <Pop crumbs={crumbs} level={token} name={crumbs.at(-1)!.name} above={going && <a href={to_run(going.id)} class="worker"><Agent size={44} does={stage_of(going)} /></a>}>
      {kind === 'area' ? (care ? <AreaIn facts={facts} care={care} now={now} /> : none)
        : kind === 'file' ? (file ? <FileIn facts={facts} shown={file} now={now} /> : none)
        : kind === 'bug' ? <BugIn facts={facts} id={Number(id)} now={now} />
        : kind === 'rule' ? <RuleIn facts={facts} id={Number(id)} />
        : <MoreIn facts={facts} id={id} now={now} />}
    </Pop>
  )
}
