import type { ComponentChildren } from 'preact'
import { useLayoutEffect, useRef, useState } from 'preact/hooks'
import type { Bug, Facts } from '../facts'
import { action_of, base, cost, leads_of, many, money, order, span, step_names, tries, wrote } from '../facts'
import { severity_of } from '../health'
import { title_of } from '../invariants'
import { to_inside, to_view } from '../links'
import { Agent, Choice, Empty, Figure, Passenger, Prose, State, Words } from '../parts'
import type { BugRow, Run, Step } from '../store'
import type { Note } from '../story'
import { event, proof_of } from '../story'
import { tags_of } from '../ties'
import { told as prose } from '../text'
import { use_rules } from './invariants'
import { Life, tone_of } from './life'
import { CodeOf, use_told } from './shared'
import { Tried, use_case } from './tried'

type Lived = { step: Step; run: Run }

const pile_most = 24
const files_most = 6
const views = ['The code', 'The test', 'The fix']
const view_of: Record<string, string> = { prove: 'The test', repair: 'The fix', verify: 'The fix', review: 'The fix', publish: 'The fix' }
const short_model = (name: string) => name.slice(name.lastIndexOf('/') + 1)

function lived_by(bug: Bug, lead: Run | undefined): Lived[] {
  const own = bug.runs.flatMap((run) => tries(run).map((step) => ({ step, run })))
  const from = lead ? tries(lead).findIndex(({ action }) => action === 'repair') : -1
  const shared = from < 0 ? [] : tries(lead!).slice(from).map((step) => ({ step, run: lead! }))
  const all = new Map([...own, ...shared].filter(({ step }) => order.includes(step.action)).map((each) => [`${each.step.action} ${each.step.started_ms}`, each]))
  return [...all.values()].sort((a, b) => a.step.started_ms - b.step.started_ms)
}

function Squares({ rows, own }: { rows: BugRow[]; own: number | undefined }) {
  const shown = [...rows].sort((a, b) => Number(b.id === own) - Number(a.id === own)).slice(0, pile_most)
  return <span class="case-bugs">{shown.map((row) => <span key={row.id} data-own={row.id === own ? '' : undefined} title={row.title ?? ''}><Passenger size={14} harm={severity_of(row.harm)} seed={row.id} /></span>)}{rows.length > shown.length && <Words kind="small" firm tone="quiet">{`+${rows.length - shown.length}`}</Words>}</span>
}

function Stop({ label, name, href = '', on = false, children }: { label: string; name: string; href?: string; on?: boolean; children?: ComponentChildren }) {
  const body = <><Words kind="small" tone="quiet">{label}</Words><Words firm>{name}</Words>{children}</>
  return <li data-on={on ? '' : undefined}>{href ? <a href={href} title={name}>{body}</a> : <span title={name}>{body}</span>}</li>
}

function Place({ facts, bug, row, lead }: { facts: Facts; bug: Bug; row: BugRow | undefined; lead: Run | undefined }) {
  const found = use_rules(facts)
  const by_id = new Map(facts.yard.rows.map((each) => [each.id, each]))
  const rule = found?.rules.find(({ id }) => id === row?.rule)
  const book = found?.books.find(({ id }) => id === rule?.book)
  const pile = facts.yard.piles?.piles.find(({ bugs }) => row && bugs.includes(row.id))
  const file = row?.file ?? bug.file
  const names = new Map(found?.rules.map((each) => [each.id, title_of(each)]))
  const pile_name = tags_of(facts, names).get(row?.id ?? 0)?.name ?? base(file)
  const run = lead ?? bug.runs.at(-1)!
  const chunk = [run.id, ...(run.with ?? [])].flatMap((id) => by_id.get(facts.yard.runs.get(id)?.row ?? 0) ?? [])
  const is_going = facts.yard.active.includes(run.id)
  const is_held = chunk.length > 1 || is_going
  const step = step_names[action_of(run)]!
  const rows = (ids: number[]) => ids.flatMap((id) => by_id.get(id) ?? [])
  return (
    <ol class="case-place" aria-label="Where it belongs">
      {book?.action && <Stop label="Action" name={book.action} href={to_view('invariants')} />}
      {rule && <Stop label="Rule" name={title_of(rule)} href={to_inside('rule', rule.id)} />}
      <Stop label="File" name={base(file) || 'No file'} href={facts.by_path.has(file) ? to_inside('file', file) : ''} />
      {pile && pile.bugs.length > 1 && <Stop label={`Pile ${pile.bugs.length}`} name={pile_name}><Squares rows={rows(pile.bugs)} own={row?.id} /></Stop>}
      {is_held && chunk.length > 1 && <Stop label={`Chunk ${chunk.length}`} name="Fixed together"><Squares rows={chunk} own={row?.id} /></Stop>}
      <Stop label="Step" name={bug.kind === 'fixed' ? 'Merged' : is_going ? step : bug.word || step} href={is_going ? to_inside('run', run.id) : ''} on={is_going}>{is_going ? <span class="case-who"><Agent size={34} does={step} wears={step} seed={run.id} /></span> : <State kind={bug.kind === 'open' ? severity_of(bug.severity) : bug.kind} word="" />}</Stop>
    </ol>
  )
}

function Outcome({ lived: { run, step }, notes, now }: { lived: Lived; notes: Note[]; now: number }) {
  const told = use_told(run)
  const [picked, pick] = useState('')
  if (told === undefined) return <div class="wait" />
  if (!told) return <Empty title="The proof is gone" body="" />
  const k = run.steps.indexOf(step)
  const heard = k < 0 ? null : event(run, step, k, told)
  const models = step.parts?.length ? step.parts.map(({ model }) => model) : step.model ? [step.model] : []
  const { edit } = proof_of(told)
  const wanted = view_of[step.action] ?? 'The code'
  const options = views.filter((each) => each !== 'The fix' || edit)
  const view = options.includes(picked) ? picked : options.includes(wanted) ? wanted : 'The code'
  return (
    <>
      <div class="case-said" data-tone={tone_of(step, now)}>
        <Words firm>{heard?.title ?? 'It was cut short and tried again'}</Words>
        {models.length > 0 && <Words kind="small" tone="quiet">{models.map(short_model).join(', ')}</Words>}
        {heard && heard.body.length > 0 && <Prose kind="small" blocks={heard.body} />}
      </div>
      <div onClick={(e) => pick((e.target as Element).closest('a')?.getAttribute('layer-name') ?? view)}><Choice options={options} value={view} hrefs={[]} /></div>
      <CodeOf run={run} told={told} view={view} notes={notes} />
    </>
  )
}

export function Case({ facts, bug, now }: { facts: Facts; bug: Bug; now: number }) {
  const own = useRef<HTMLDivElement>(null)
  const [wide, measure] = useState(0)
  const [at, turn] = useState(0)
  useLayoutEffect(() => {
    const read = () => own.current && measure(own.current.clientWidth)
    const watch = new ResizeObserver(() => requestAnimationFrame(read))
    watch.observe(own.current!)
    read()
    return () => watch.disconnect()
  }, [])
  const last = bug.runs.at(-1)!
  const row = bug.row ?? facts.yard.rows.find(({ id }) => id === last.row)
  const leads = leads_of(facts)
  const lead = bug.runs.map(({ id }) => leads.get(id)).find(Boolean) ?? facts.every.findLast((run) => bug.runs.some(({ id }) => run.with?.includes(id)))
  const lived = lived_by(bug, lead)
  const file = use_case(row?.id, `${lived.length}-${lived.at(-1)?.step.result ?? ''}`)
  const held = lived.find(({ step }) => step.started_ms === at) ?? lived.at(-1)
  const best = bug.runs.findLast((run) => run.story) ?? last
  const told = use_told(best)
  const files = [...new Set([bug.file, ...(told?.run.changed ?? [])])].filter((path) => facts.by_path.has(path)).slice(0, files_most)
  const drafts = lived.filter(({ step }) => wrote(step)).length
  const full = told ? proof_of(told).proof.claim?.claim ?? '' : ''
  return (
    <div class="case" ref={own}>
      <Place facts={facts} bug={bug} row={row} lead={lead} />
      <div class="read"><Prose blocks={prose(full || bug.story, 420)} /></div>
      <div class="figures">
        <Figure value={span((bug.kind === 'fixed' ? bug.fixed_ms : now) - bug.first_ms)} label={bug.kind === 'fixed' ? 'from found to fixed' : 'since found'} />
        <Figure value={String(drafts)} label={drafts === 1 ? 'fix written' : 'fixes written'} />
        <Figure value={money(cost(bug))} label="spent" />
      </div>
      {held && wide > 0 && <div class="case-life"><Life steps={lived.map(({ step }) => step)} now={now} wide={wide} at={held.step.started_ms} pick={(step) => turn(step.started_ms)} /><div class="in-step"><Outcome key={`${held.run.id} ${held.step.started_ms}`} lived={held} notes={file?.edits ?? []} now={now} /></div></div>}
      {row && file && <Tried key={row.id} facts={facts} file={file} now={now} />}
      {files.length > 1 && <div class="case-files"><Words firm>{many(files.length, 'file')}</Words>{files.map((path) => <a key={path} href={to_inside('file', path)} title={path}><Words kind="small" firm>{base(path)}</Words></a>)}</div>}
    </div>
  )
}
