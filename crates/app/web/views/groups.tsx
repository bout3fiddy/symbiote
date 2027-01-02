import { useMemo, useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { many, order, since, span, step_names } from '../facts'
import { severities, severity_of } from '../health'
import { title_of } from '../invariants'
import { use_rules } from '../known'
import { to_inside, to_run } from '../links'
import { Agent, Passenger, Words } from '../parts'
import type { BugRow } from '../store'
import type { Chunk, Group } from '../ties'
import { groups_of, resting } from '../ties'
import { use_woken } from '../woken'

const [bugs_most, squares_most] = [4, 32]
const line = order.slice(order.indexOf('repair'))
const worst_first = (a: BugRow, b: BugRow) => severities.indexOf(severity_of(a.harm)) - severities.indexOf(severity_of(b.harm)) || a.id - b.id
const total = ({ chunks, loose }: Group) => loose.length + chunks.reduce((sum, { bugs }) => sum + bugs.length, 0)

function waits_of(rows: BugRow[]): [string, BugRow[]][] {
  const all = new Map<string, BugRow[]>()
  for (const row of [...rows].sort(worst_first)) all.set(row.step ?? 'prove', [...(all.get(row.step ?? 'prove') ?? []), row])
  return [...all].sort(([a], [b]) => order.indexOf(b) - order.indexOf(a))
}

function Track({ step, is_going }: { step: string; is_going: boolean }) {
  const at = line.indexOf(step)
  return at < 0 ? null : <span class="tied-line" aria-hidden="true">{line.map((each, k) => <i key={each} data-at={k < at ? 'past' : k === at ? (is_going ? 'now' : 'next') : undefined} />)}</span>
}

function BugLines({ rows, page_of }: { rows: BugRow[]; page_of: Map<number, number> }) {
  const [all, show] = useState(false)
  const shown = all ? rows : rows.slice(0, rows.length === bugs_most + 1 ? rows.length : bugs_most)
  const more = rows.length - shown.length
  const link = ({ id, run }: BugRow) => (page_of.has(id) ? to_inside('bug', page_of.get(id)!) : run ? to_run(run) : '')
  return (
    <>
      {shown.map((row) => {
        const title = row.title || 'Not read yet'
        return <a key={row.id} class="tied-bug" {...(link(row) ? { href: link(row) } : {})} title={title}><Passenger size={14} harm={severity_of(row.harm)} seed={row.id} /><Words kind="small">{title}</Words></a>
      })}
      {more > 0 && <button class="more" onClick={() => show(true)}><Words kind="small" firm>{`+${more}`}</Words></button>}
    </>
  )
}

function ChunkBox({ chunk: { id, run, step, is_going, bugs }, now, page_of }: { chunk: Chunk; now: number; page_of: Map<number, number> }) {
  const name = step_names[step] ?? step
  const says = `${many(bugs.length, 'bug')}${bugs.length > 1 ? ' fixed together' : ''}, ${is_going ? `${name}, ${span(now - since(run))}` : `waiting for ${name}`}`
  return (
    <div class="tied-box" data-on={is_going ? '' : undefined}>
      <a class="tied-top" href={to_inside('run', id)} title={says} aria-label={says}>
        <span class="tied-who">{is_going && <Agent size={26} does={name} wears={name} seed={id} />}</span>
        <span class="tied-step"><Words firm tone={is_going ? 'work' : 'ink'}>{name}</Words></span>
        <Track step={step} is_going={is_going} />
        <Words kind="small" tone="quiet">{is_going ? span(now - since(run)) : 'waiting'}</Words>
      </a>
      <BugLines rows={bugs} page_of={page_of} />
    </div>
  )
}

function Squares({ group: { chunks, loose } }: { group: Group }) {
  const rows = [...chunks.flatMap(({ bugs }) => bugs), ...loose].slice(0, squares_most)
  return <span class="case-bugs">{rows.map((row) => <Passenger key={row.id} size={14} harm={severity_of(row.harm)} seed={row.id} />)}</span>
}

export function Groups({ facts, now, narrow }: { facts: Facts; now: number; narrow: boolean }) {
  const [opened, open] = useState('')
  const found = use_rules(facts)
  const names = useMemo(() => new Map(found?.rules.map((rule) => [rule.id, title_of(rule)])), [found])
  const groups = use_woken(facts, now, () => groups_of(facts, names, now), [names])
  const page_of = useMemo(() => new Map(facts.bugs.flatMap((bug) => [...bug.runs.flatMap(({ row }) => (row ? [[row, bug.id] as const] : [])), ...(bug.row ? [[bug.row.id, bug.id] as const] : [])])), [facts])
  return (
    <div class="tied">
      {groups.map((group) => {
        const { key, name, said, href, chunks, loose, leaves_ms } = group
        const wait = leaves_ms && leaves_ms > now ? span(leaves_ms - now) : ''
        return (
          <section key={key} class="tied-pile" aria-label={`${said || name}, ${many(total(group), 'bug')}`}>
            {narrow
              ? <button class="tied-name" aria-expanded={opened === key} onClick={() => open(opened === key ? '' : key)}><Words firm>{name}</Words><Words kind="figure">{String(total(group))}</Words><Squares group={group} />{group.chunks.some(({ is_going }) => is_going) && <span class="tied-crew">{group.chunks.filter(({ is_going }) => is_going).map(({ id, step }) => <Agent key={id} size={22} does={step_names[step] ?? step} wears={step_names[step] ?? step} seed={id} />)}</span>}</button>
              : <a class="tied-name" {...(href ? { href } : {})} title={said || name}><Words firm>{name}</Words><Words kind="figure">{String(total(group))}</Words></a>}
            {(!narrow || opened === key) && <div class="tied-in">
              {chunks.map((chunk) => <ChunkBox key={chunk.id} chunk={chunk} now={now} page_of={page_of} />)}
              {waits_of(loose).map(([step, rows]) => <div key={step} class="tied-box" data-loose=""><div class="tied-top"><Words firm tone="quiet">{step_names[step] ?? step}</Words><Track step={step} is_going={false} /><Words kind="small" tone="quiet">{wait && step === 'repair' ? `leaves in ${wait}` : `${rows.length} ${key === resting.key ? 'resting' : 'waiting'}`}</Words></div><BugLines rows={rows} page_of={page_of} /></div>)}
            </div>}
          </section>
        )
      })}
    </div>
  )
}
