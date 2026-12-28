import type { ComponentChildren } from 'preact'
import { useMemo } from 'preact/hooks'
import type { Bug, Facts, Rated } from '../facts'
import { ago, base, many, span } from '../facts'
import type { Open } from '../health'
import { back, given_up, pile_names, piles, resting, severity_names, standing } from '../health'
import { api, to_inside, to_run, to_view } from '../links'
import { Code, Empty, Key, Lines, Piles, Row, State, Words } from '../parts'
import type { Run } from '../store'
import { useAnswer, useAnswers } from '../store'
import type { Told } from '../story'
import { cites_of, fix_lines, pieces_of, place, proof_of, test_lines, verdict } from '../story'
import { short } from '../text'
import { Wide } from '../whole'

export type Turn = { line: number; kind: string }
export type Fn = { name: string; line: number; lines: number; branches: number; forks?: Turn[] }
export type Past = { path: string; days: { day: string; lines: number; branches: number; hardest: number; edits: number; fixes: number }[]; functions: Fn[] }

export const use_past = (path: string) => useAnswer<Past>(path ? api('file', `path=${encodeURIComponent(path)}`) : '')
export const use_told = (run: Run | undefined) => useAnswer<Told>(run ? api('run', `id=${run.id}&at=${run.finished_ms ?? `${run.steps.length}-${run.steps.at(-1)?.result}`}`) : '')
const cited_most = 5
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
        <Row key={b.id} href={to_inside('bug', b.id)} title={b.title} note={`${base(b.file)}${area_of(b.file) ? ` in ${area_of(b.file)}` : ''}, ${b.kind === 'fixed' ? `fixed ${ago(b.fixed_ms, now)}` : `found ${ago(b.first_ms, now)}`}`} end={<State kind={b.kind} word={b.word} />} last={k === bugs.length - 1} />
      ))}
    </div>
  )
}

export function OpenRows({ bugs, facts, now }: { bugs: Open[]; facts: Facts; now: number }) {
  const place = (path: string) => (path ? `${base(path)}${facts.by_path.has(path) ? ` in ${facts.by_path.get(path)!.area}` : ''}` : 'No file yet')
  const link = (bug: Open) => (bug.is_proven ? to_inside('bug', bug.id) : bug.run ? to_run(bug.run) : '')
  return <div class="list">{bugs.map((b, k) => <Row key={`${b.is_proven} ${b.id}`} href={link(b)} title={short(b.title, 140)} note={`${place(b.file)}, ${b.is_proven ? `open ${span(now - b.first_ms)}` : `found ${ago(b.first_ms, now)}`}, ${standing(b, now)}`} end={<State kind={b.is_proven ? b.severity : 'claimed'} word={b.is_proven ? '' : severity_names[b.severity]} />} last={k === bugs.length - 1} />)}</div>
}

export function Stands({ stands, now, chosen = '', children }: { stands: Open[]; now: number; chosen?: string; children?: ComponentChildren }) {
  const shown = piles.flatMap((step) => {
    const bugs = stands.filter((bug) => bug.step === step)
    if (step === given_up && !bugs.length && chosen !== step) return []
    const longest = bugs.length ? span(now - Math.min(...bugs.map((bug) => bug.since_ms))) : ''
    return {
      name: pile_names[step]!, href: to_view(`bugs/${step}`), apart: step === given_up || step === resting, note: step === resting && bugs.length ? `Next ${back(Math.min(...bugs.map((bug) => bug.until_ms ?? 0)), now)}` : bugs.length > 1 ? `Up to ${longest}` : longest,
      bugs: bugs.map((bug) => `${bug.is_proven ? bug.severity : 'claimed'}${bug.is_now ? ' now' : ''}`),
    }
  })
  return (
    <>
      <div class="under">
        <Words kind="small" tone="quiet">Open bugs by step</Words>
        <Key>{children}{stands.some((bug) => bug.is_now) && <span class="now"><Words kind="small" firm>Being worked on</Words></span>}</Key>
      </div>
      <Wide>{(wide) => <Piles piles={shown} chosen={pile_names[chosen] ?? ''} wide={wide} />}</Wide>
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
      href={to_inside('file', file.path)} title={base(file.path)} note={file.why || `${file.lines} lines`} last={last}
      lead={<Lines small series={[{ name: 'Hardest function', tone: 'plain', values: values.length > 1 ? values : [...values, ...values, 0].slice(0, 2) }]} labels={values.length > 1 ? values.map(String) : ['', '']} />}
      end={<Words kind="title" tone={file.risk >= 70 ? 'bug' : 'ink'}>{String(file.risk)}</Words>}
    />
  )
}

export function CodeOf({ run, told, view }: { run: Run; told: Told; view: string }) {
  const { proof, edit } = proof_of(told)
  const head = told.run.run.base.head
  const cites = useMemo(() => cites_of(told.run.run.target, proof.claim ?? {}), [told])
  const file = cites.find((c) => c.file === run.home)?.file ?? cites[0]?.file ?? run.home
  const from = (path: string) => api('source', `head=${head}&path=${encodeURIComponent(path)}`)
  const homes = [...new Set([...(edit ? pieces_of(edit).flatMap((each) => each.path ?? []) : []), ...(told.run.changed ?? []), run.home, run.file])].slice(0, 8)
  const here = useAnswer<{ text: string }>(view === 'The code' ? from(file) : '')
  const sources = useAnswers<{ text: string }>(view === 'The fix' && edit ? homes.map(from) : [])
  if (view === 'The test') {
    const probe = proof.claim?.probe ?? proof.probe
    if (!probe) return <Empty title="No test yet" body="Symbiote has not written a test that shows this bug." />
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
    if (!edit) return <Empty title="No fix yet" body="Symbiote has not written a fix for this bug." />
    if (sources === undefined) return <div class="wait" />
    return <Code says={[{ tone: 'cut', word: 'Taken out' }, { tone: 'add', word: 'Added' }]} lines={fix_lines(edit, new Map(homes.map((path, k) => [path, sources[k]?.text ?? ''])))} />
  }
  if (here === undefined) return <div class="wait" />
  const lines = here ? place(here.text, cites.filter((each) => each.file === file), file) : []
  if (lines.length === 0) return <Empty title="No line named" body="Symbiote described this bug without naming a line." />
  return <Code says={[{ tone: 'mark', word: 'Where the bug is' }]} lines={[{ n: null, text: file, tone: 'file' }, ...lines]} />
}
