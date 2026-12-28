import type { ComponentChildren } from 'preact'
import { useMemo, useState } from 'preact/hooks'
import type { AreaCare, Mood, Shown } from '../care'
import { areas_by, is_bad, mood_of, mood_words, reasons_of, risky, shown_of, solid, solid_words } from '../care'
import { look_of, Moving, workers_of } from '../crew'
import type { Facts } from '../facts'
import { ago, base, cost, is_early, many, money, span, stage_of, wrote, tries } from '../facts'
import { severity_of } from '../health'
import { name_of } from '../invariants'
import { hits_of, scene_of, Stand } from '../stand'
import type { Inside } from '../links'
import { api, fn_token, to_area, to_bug, to_file, to_inside, to_invariant, to_outside, to_run } from '../links'
import { Agent, Area, Choice, Code, Empty, Face, Figure, Key, Meter, Prose, Row, State, Strand, Strip, Words } from '../parts'
import { use_live, use_writing } from '../live'
import type { Hop, Move } from '../moves'
import { rules_in, said_of } from '../moves'
import { Pop } from '../pop'
import { useAnswer } from '../store'
import { doing, proof_of } from '../story'
import { short, told as prose } from '../text'
import { Wide } from '../whole'
import { Every, Growth } from './growth'
import { use_rules } from './invariants'
import type { Measure } from './measures'
import { Measured, measure_titles, measures } from './measures'
import { BookIn } from './books'
import { Changes } from './edits'
import { FnIn, Tangled } from './paths'
import { CodeOf, use_cites, use_past, use_told } from './shared'
import { Typed } from './writers'

const rows_most = 6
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

export const Part = ({ title, note = '', children }: { title: string; note?: string; children: ComponentChildren }) => <section class="part"><div><Words kind="title">{title}</Words>{note && <Words kind="small" tone="quiet">{note}</Words>}</div>{children}</section>
const Says = ({ href, children }: { href: string; children: string }) => (href ? <Whole href={href}>{children}</Whole> : <Words kind="small" tone="quiet">{children}</Words>)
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
      <div class="tiles" onClick={reach}><Moving facts={facts} workers={workers}><Wide>{(wide) => <Area named={false} name={care.name} bugs={0} worst={bad[0]?.file.path ?? ''} files={care.files.map(({ file, state }) => ({ id: file.path, name: base(file.path), size: Math.max(16, file.lines), state }))} wide={wide} tall={wide < 500 ? 240 : 300} />}</Wide></Moving></div>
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
  const found = use_cites(facts, file.path, bugs)
  if (past === undefined || found === undefined) return <div class="wait" />
  const cited = found.at.map(({ bug, from, to }) => ({ id: `bug ${bug}`, from, to, tone: 'bug' as const }))
  const tangled = (past?.functions ?? []).filter((each) => each.branches > hard_least)
  const hard = tangled.map((each) => ({ id: fn_token(file.path, each), from: each.line, to: each.line + each.lines, tone: 'hard' as const }))
  const lines = Math.max(file.lines, ...cited.map((each) => each.to), ...(past?.functions ?? []).map((each) => each.line + each.lines))
  const bug = bugs.find(({ id }) => near === `bug ${id}`)
  const fn = tangled.find((each) => fn_token(file.path, each) === near)
  const read = (e: Event) => {
    const mark = (e.target as Element).closest('[data-mark]')?.getAttribute('data-mark')
    if (mark) point(mark)
  }
  const inside = bug ? to_inside('bug', bug.id) : fn ? to_inside('fn', near) : ''
  const open = () => { if (inside) location.hash = inside }
  return (
    <Part title="Where in the file" note={`From the first line to the last.${found.is_moved ? ' Bugs are marked where they were when found.' : ''}`}>
      <div class="strand" onPointerMove={read} onPointerDown={read} onClick={open}>
        <Wide>{(wide) => <Strand lines={lines} marks={[...cited, ...hard]} ground={is_bad(state) || state === 'claimed' ? (file.checks ? 'changed' : 'bare') : (state as 'checked')} chosen={near} wide={wide} />}</Wide>
      </div>
      <Says href={inside}>{bug ? bug.title : fn ? `${fn.name}, ${many(fn.branches, 'path')} through ${many(fn.lines, 'line')}` : [cited.length ? 'Orange is where a bug is, press it to look.' : '', hard.length ? 'Dark is a function that is hard to test, press it to see its paths.' : ''].filter(Boolean).join(' ') || 'No bug and no hard function in it.'}</Says>
      <Tangled path={file.path} functions={tangled} />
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
        {going && <Whole href={to_inside('run', going.id)}>{`Follow the agent, ${stage_of(going).toLowerCase()} stage`}</Whole>}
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

const command_most = 14

function log_command(command: string) {
  const lines = command.split('\n')
  const shown = lines.slice(0, command_most).map((text) => ({ n: null, text, tone: '' }))
  return lines.length > command_most ? [...shown, { n: null, text: '', tone: 'gap' }] : shown
}

function RunIn({ facts, id, now }: { facts: Facts; id: number; now: number }) {
  const live = use_live(facts).get(id)
  const text = use_writing(facts).get(id) ?? ''
  const [held, hold] = useState('')
  const run = facts.yard.runs.get(id)
  const told = use_told(run)
  const found = use_rules(facts)
  const key = ({ hop, move }: { hop: Hop; move: Move }) => `${move.nr} ${said_of(hop)}`
  const shown = live?.past.find((each) => key(each) === held) ?? live?.past[0]
  const hop = shown?.hop
  const path = hop?.path || (run && run.file !== '.' ? run.file : '')
  const source = useAnswer<{ text: string }>(told && path ? api('source', `head=${told.run.run.base.head}&path=${encodeURIComponent(path)}`) : '')
  const code = useMemo(() => (source && hop?.path ? scene_of(source.text, hop, path) : null), [source, hop?.nr, hop?.from, hop?.word, path])
  if (!run) return <Empty title="That agent is done" body="Symbiote no longer keeps its record." mood="asleep" />
  const going = facts.yard.active.includes(id)
  const lines = source?.text.split('\n').length ?? 0
  const hits = source && hop?.verb === 'Searching' ? hits_of(source.text, hop) : null
  const marks = hits ? hits.map((line) => ({ id: `hit ${line}`, from: line, to: line, tone: 'now' as const })) : hop && hop.to > 0 ? [{ id: 'now', from: hop.from, to: Math.min(hop.to, lines), tone: 'now' as const }] : hop?.path ? [{ id: 'now', from: 1, to: lines, tone: 'now' as const }] : []
  const command = shown ? log_command(shown.move.command) : []
  const start = run.about ? found?.promises.get(run.about) : undefined
  const why = run.title ? short(run.title, 160) : start ? `For: ${short(start.words, 160)}` : ''
  return (
    <>
      <div class="told">
        <Agent size={60} does={text ? 'write' : hop ? look_of(hop.verb, stage_of(run)) : stage_of(run)} wears={stage_of(run)} mood={going ? 'awake' : 'asleep'} seed={id} />
        <div><Words kind="title">{!going ? 'This agent is done' : text ? 'Writing rules' : hop ? said_of(hop) : doing(run)}</Words><Words firm tone="quiet">{[is_early(run) ? doing(run) : `${stage_of(run)} stage${run.file === '.' ? '' : `, started on ${base(run.file)}`}`, `${span(now - run.started_ms)} so far`, live ? many(live.total, 'command') : ''].filter(Boolean).join(', ')}</Words>{why && <Words kind="small" tone="quiet">{why}</Words>}</div>
      </div>
      {text && <Part title="What it is writing" note="Each sentence is a rule. They are checked before they count."><div class="list">{rules_in(text).map((rule, k, all) => <div key={k} class="said"><Typed text={rule} is_last={k === all.length - 1} /></div>)}</div></Part>}
      <Changes facts={facts} run={run} going={going} />
      {!live && !text && <Empty title={going ? 'No command yet' : 'Nothing to watch'} body={going ? 'What it opens shows here as soon as it runs its first command.' : 'Its whole story is in the run.'} mood={going ? 'awake' : 'asleep'} />}
      {source && hop?.path && lines > 1 && <Part title={base(path)} note={hits ? (hits.length ? `Blue is where it finds ${hop.word}, ${many(hits.length, 'line')} of ${lines.toLocaleString('en-GB')}.` : `${code?.none}.`) : hop.to > 0 ? `Blue is what it has open, ${many(Math.min(hop.to, lines) - hop.from + 1, 'line')} of ${lines.toLocaleString('en-GB')}.` : `All ${lines.toLocaleString('en-GB')} lines, no part named.`}>
        <div><Wide>{(wide) => <Strand lines={lines} marks={marks} ground="bare" wide={wide} />}</Wide></div>
        {code && code.rows.length > 0 && <div class="tall"><Stand key={code.key} scene={code} does={look_of(hop.verb, stage_of(run))} wears={stage_of(run)} seed={id} /></div>}
        {['repair', 'verify'].includes(run.steps.at(-1)?.action ?? '') && <Words kind="small" tone="quiet">This is the project as it was at the start, without what the agent changed.</Words>}
      </Part>}
      {command.length > 0 && <Part title="The command" note={shown!.move.is_done ? (shown!.move.code ? `Ended with code ${shown!.move.code}.` : 'Ended well.') : 'Running now.'}><Code says={[]} lines={command} /></Part>}
      {live && live.past.length > 1 && <Part title="Where it has been" note="Newest first. Press one to look at it."><div class="list" onClick={(e) => {
        const at = (e.target as Element).closest('[data-past]')?.getAttribute('data-past')
        if (at != null) hold(at === held ? '' : at)
      }}>{live.past.map((each, k) => <div key={`${key(each)} ${k}`} data-past={key(each)} class="past"><Row title={said_of(each.hop)} note="" chosen={key(each) === held} end={<span />} last={k === live.past.length - 1} /></div>)}</div></Part>}
      <div class="foot">
        {held ? <button class="link follow" onClick={() => hold('')}><Words kind="small" firm>Follow it live again</Words></button> : <Words kind="small" tone="quiet">{going && live ? 'This follows the agent, a few seconds behind.' : ''}</Words>}
        <Whole href={to_run(id)}>The whole run</Whole>
      </div>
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
  const fn_name = kind === 'fn' ? id.split(':')[1] ?? '' : ''
  const path = kind === 'file' ? id : kind === 'fn' ? id.split(':').slice(2).join(':') : bug?.file ?? ''
  const file = shown.find((each) => each.file.path === path)
  const found = use_rules(facts)
  const held = kind === 'rule' ? found?.rules.find((rule) => rule.id === Number(id))?.book ?? Number(id) : kind === 'book' ? Number(id) : undefined
  const book = found?.books.find((each) => each.id === held)
  const area = kind === 'area' ? id : file?.file.area ?? ''
  const care = areas.find(({ name }) => name === area)
  const going = kind === 'run' ? undefined : facts.going.find((run) => run.file === path)
  const crumbs = [
    { name: kind === 'more' && measures.includes(id as Measure) ? 'Symbiote' : ['rule', 'book'].includes(kind) ? 'Rules' : kind === 'run' ? 'Agents' : 'The code', href: to_outside() },
    ...(care ? [{ name: area, href: to_inside('area', area) }] : []),
    ...(file ? [{ name: base(path), href: to_inside('file', path) }] : []),
    ...(kind === 'bug' ? [{ name: 'Bug', href: to_inside('bug', id) }] : []),
    ...(kind === 'fn' ? [{ name: fn_name, href: to_inside('fn', id) }] : []),
    ...(kind === 'run' ? [{ name: `Run ${id}`, href: to_inside('run', id) }] : []),
    ...(book ? [{ name: name_of(book), href: to_inside('book', book.id) }] : []),
    ...(kind === 'rule' ? [{ name: 'Rule', href: to_inside('rule', id) }] : []),
    ...(kind === 'more' ? [{ name: more_titles[id]?.[0] ?? '', href: to_inside('more', id) }] : []),
  ]
  const none = <Empty title="That is not here" body="It may have been renamed or taken out." mood="asleep" />
  return (
    <Pop crumbs={crumbs} level={token} name={crumbs.at(-1)!.name} above={going && <a href={to_inside('run', going.id)} class="worker"><Agent size={44} does={stage_of(going)} /></a>}>
      {kind === 'area' ? (care ? <AreaIn facts={facts} care={care} now={now} /> : none)
        : kind === 'file' ? (file ? <FileIn facts={facts} shown={file} now={now} /> : none)
        : kind === 'bug' ? <BugIn facts={facts} id={Number(id)} now={now} />
        : kind === 'fn' ? (file ? <FnIn key={id} facts={facts} shown={file} token={id} now={now} /> : none)
        : kind === 'run' ? <RunIn key={id} facts={facts} id={Number(id)} now={now} />
        : kind === 'book' ? <BookIn facts={facts} id={Number(id)} />
        : kind === 'rule' ? <RuleIn facts={facts} id={Number(id)} />
        : <MoreIn facts={facts} id={id} now={now} />}
    </Pop>
  )
}
