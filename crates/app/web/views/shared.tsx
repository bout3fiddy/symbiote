import type { ComponentChildren } from 'preact'
import { useMemo, useState } from 'preact/hooks'
import type { Bug, Facts, Rated } from '../facts'
import { ago, base, many } from '../facts'
import type { Open } from '../health'
import { given_up, pile_names, piles, resting, severity_names, severity_of } from '../health'
import { api, to_inside, to_run, to_view } from '../links'
import { Choice, Code, Empty, Key, Lines, Piles, Row, State, Words } from '../parts'
import type { Run } from '../store'
import { useAnswer, useAnswers } from '../store'
import type { Line, Note, Told } from '../story'
import { cites_of, fix_lines, is_test, pieces_of, place, proof_of, test_lines, verdict } from '../story'
import { short } from '../text'
import { Wide } from '../whole'
import { Groups } from './groups'
import type { Sort } from './heaps'
import { Heaps, sorts } from './heaps'

export type Turn = { line: number; kind: string }
export type Fn = { name: string; line: number; lines: number; branches: number; forks?: Turn[] }
export type Past = { path: string; days: { day: string; lines: number; branches: number; hardest: number; edits: number; fixes: number }[]; functions: Fn[] }

export const use_past = (path: string) => useAnswer<Past>(path ? api('file', `path=${encodeURIComponent(path)}`) : '')
export const use_told = (run: Run | undefined) => useAnswer<Told>(run ? api('run', `id=${run.id}&at=${run.finished_ms ?? `${run.steps.length}-${run.steps.at(-1)?.result}`}`) : '')
const [cited_most, files_most] = [5, 4]
export function use_cites(facts: Facts, path: string, bugs: { id: number }[]): { at: { bug: number; from: number; to: number }[]; is_moved: boolean } | undefined {
  const file = facts.by_path.get(path)
  const runs = bugs.slice(0, cited_most).flatMap(({ id }) => {
    const run = facts.bugs.find((bug) => bug.id === id)?.runs.findLast((each) => each.story)
    return run ? [{ id, run }] : []
  })
  const told = useAnswers<Told>(runs.map(({ run }) => api('run', `id=${run.id}&at=${run.finished_ms ?? `${run.steps.length}-${run.steps.at(-1)?.result}`}`)))
  if (told === undefined) return undefined
  const at = told.flatMap((each, k) => (each ? cites_of(each.run.run.target, proof_of(each).proof.claim ?? {}).filter((cite) => cite.file === path).map((cite) => ({ bug: runs[k]!.id, from: cite.line, to: cite.end })) : []))
  return { at, is_moved: at.length > 0 && runs.some(({ run }) => file?.edited.some((ms) => ms > run.started_ms)) }
}
export const day_name = (day: string) => new Date(`${day}T12:00`).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' })

export function BugRows({ bugs, now, area_of }: { bugs: Bug[]; now: number; area_of: (path: string) => string }) {
  return (
    <div class="list">
      {bugs.map((b, k) => (
        <Row key={b.id} href={to_inside('bug', b.id)} title={b.title} note={`${base(b.file)}, ${ago(b.kind === 'fixed' ? b.fixed_ms : b.first_ms, now)}`} end={b.kind === 'open' || b.kind === 'ready' ? <State kind={severity_of(b.severity)} /> : <State kind={b.kind} word={b.word} />} last={k === bugs.length - 1} />
      ))}
    </div>
  )
}

export function OpenRows({ bugs, facts, now }: { bugs: Open[]; facts: Facts; now: number }) {
  const link = (bug: Open) => (bug.is_proven ? to_inside('bug', bug.id) : bug.run ? to_run(bug.run) : '')
  return <div class="list">{bugs.map((b, k) => <Row key={`${b.is_proven} ${b.id}`} href={link(b)} title={short(b.title, 140)} note={`${b.file ? `${base(b.file)}, ` : ''}${ago(b.first_ms, now)}`} end={<State kind={b.is_proven ? b.severity : 'claimed'} word={b.is_proven ? '' : severity_names[b.severity]} />} last={k === bugs.length - 1} />)}</div>
}

export function Stands({ stands, now, chosen = '', children }: { stands: Open[]; now: number; chosen?: string; children?: ComponentChildren }) {
  const shown = piles.flatMap((step) => {
    const bugs = stands.filter((bug) => bug.step === step)
    if (step === given_up && !bugs.length && chosen !== step) return []
    return {
      name: pile_names[step]!, href: to_view(`bugs/${step}`), apart: step === given_up || step === resting, note: '',
      bugs: bugs.map((bug) => `${bug.is_proven ? bug.severity : 'claimed'}${bug.is_now ? ' now' : ''}`),
    }
  })
  return (
    <>
      <div class="under">
        <Key>{children}{stands.some((bug) => bug.is_now) && <span class="now"><Words kind="small" firm>Being worked on</Words></span>}</Key>
      </div>
      <Wide>{(wide) => <Piles piles={shown} chosen={pile_names[chosen] ?? ''} wide={wide} />}</Wide>
    </>
  )
}

const sorted_by = { at: 'Piles' as Sort }

export function OpenPiles({ facts, stands, now, chosen = '', children }: { facts: Facts; stands: Open[]; now: number; chosen?: string; children?: ComponentChildren }) {
  const [sort, turn] = useState<Sort>(piles.includes(chosen) ? 'Steps' : sorted_by.at)
  const press = (e: MouseEvent) => {
    const name = sorts.find((each) => each === (e.target as Element).closest('a')?.getAttribute('layer-name'))
    if (!name) return
    sorted_by.at = name
    turn(name)
  }
  return (
    <>
      <div onClick={press}><Choice options={[...sorts]} value={sort} /></div>
      {sort === 'Piles' ? <Groups facts={facts} now={now} narrow={innerWidth < 700} /> : sort === 'Steps' ? <Stands stands={stands} now={now} chosen={chosen}>{children}</Stands> : <>
        <div class="under"><Key>{children}{stands.some((bug) => bug.is_now) && <span class="now"><Words kind="small" firm>Being worked on</Words></span>}</Key></div>
        <Heaps facts={facts} open={stands} sort={sort} />
      </>}
    </>
  )
}

export function FileState({ file }: { file: Rated | undefined }) {
  if (!file) return <span />
  return <State kind={file.open ? 'open' : file.fixed ? 'fixed' : file.checks ? 'checked' : 'bare'} word={file.open ? many(file.open, 'open bug') : ''} />
}

export function FileRow({ file, last }: { file: Rated; last: boolean }) {
  const past = use_past(file.path)
  const values = past?.days.map((d) => d.hardest) ?? []
  return (
    <Row
      href={to_inside('file', file.path)} title={base(file.path)} note="" last={last}
      lead={<Lines small series={[{ name: 'Hardest function', tone: 'plain', values: values.length > 1 ? values : [...values, ...values, 0].slice(0, 2) }]} labels={values.length > 1 ? values.map(String) : ['', '']} />}
      end={<Words kind="title" tone={file.risk >= 70 ? 'bug' : 'ink'}>{String(file.risk)}</Words>}
    />
  )
}

export function CodeOf({ run, told, view, notes = [] }: { run: Run; told: Told; view: string; notes?: Note[] }) {
  const { proof, edit } = proof_of(told)
  const head = told.run.run.base.head
  const cites = useMemo(() => cites_of(told.run.run.target, proof.claim ?? {}), [told])
  const named = [...new Set(cites.map(({ file }) => file))].filter((file) => !is_test(file)).sort((a, b) => Number(b === run.home) - Number(a === run.home)).slice(0, files_most)
  const files = named.length ? named : [run.home]
  const from = (path: string) => api('source', `head=${head}&path=${encodeURIComponent(path)}`)
  const homes = [...new Set([...(edit ? pieces_of(edit).flatMap((each) => each.path ?? []) : []), ...(told.run.changed ?? []), run.home, run.file])].slice(0, 8)
  const here = useAnswers<{ text: string }>(view === 'The code' ? files.map(from) : [])
  const sources = useAnswers<{ text: string }>(view === 'The fix' && edit ? homes.map(from) : [])
  if (view === 'The test') {
    const probe = proof.claim?.probe ?? proof.probe
    if (!probe) return <Empty title="No test yet" body="" />
    const { lines, found } = test_lines(probe, proof.failure ?? '', run.file)
    const said = verdict(proof.failure ?? '')
    return (
      <>
        <Code says={[{ tone: 'mark', word: found ? 'Where the test failed' : 'What the test checks' }]} lines={lines} />
        {said.length > 0 && <Code says={[{ tone: 'good', word: 'What should happen' }, { tone: 'mark', word: 'What happened' }]} lines={said} />}
      </>
    )
  }
  if (view === 'The fix') {
    if (!edit) return <Empty title="No fix yet" body="" />
    if (sources === undefined) return <div class="wait" />
    return <Code says={[{ tone: 'cut', word: 'Taken out' }, { tone: 'add', word: 'Added' }]} lines={[...(edit.invariant ? [{ n: null, text: edit.invariant, tone: 'right' }] : []), ...fix_lines(edit, new Map(homes.map((path, k) => [path, sources[k]?.text ?? ''])), notes)]} />
  }
  if (here === undefined) return <div class="wait" />
  const lines = files.flatMap((file, k): Line[] => {
    const rows = here[k] ? place(here[k]!.text, cites.filter((each) => each.file === file), file) : []
    return rows.length ? [{ n: null, text: file, tone: 'file' }, ...rows] : []
  })
  if (lines.length === 0) return <Empty title="No line named" body="" />
  return <Code says={[{ tone: 'mark', word: 'Where the bug is' }]} lines={lines} />
}
