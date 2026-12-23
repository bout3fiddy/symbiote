import { useMemo } from 'preact/hooks'
import type { Bug, Rated } from '../facts'
import { ago, base, many } from '../facts'
import { api, to_bug, to_file } from '../links'
import { Code, Empty, Lines, Row, State, Words } from '../parts'
import type { Run } from '../store'
import { useAnswer } from '../store'
import type { Told } from '../story'
import { cites_of, fix_lines, place, proof_of, test_lines } from '../story'

export type Past = { path: string; days: { day: string; lines: number; branches: number; hardest: number; edits: number; fixes: number }[]; functions: { name: string; line: number; lines: number; branches: number }[] }

export const use_past = (path: string) => useAnswer<Past>(path ? api('file', `path=${encodeURIComponent(path)}`) : '')
export const use_told = (run: Run | undefined) => useAnswer<Told>(run ? api('run', `id=${run.id}&at=${run.finished_ms ?? `${run.steps.length}-${run.steps.at(-1)?.result}`}`) : '')
export const day_name = (day: string) => new Date(`${day}T12:00`).toLocaleDateString('en-GB', { day: 'numeric', month: 'short' })

export function BugRows({ bugs, now, area_of }: { bugs: Bug[]; now: number; area_of: (path: string) => string }) {
  return (
    <div class="list">
      {bugs.map((b, k) => (
        <Row key={b.id} href={to_bug(b.id)} title={b.title} note={`${base(b.file)}${area_of(b.file) ? ` in ${area_of(b.file)}` : ''}, ${b.kind === 'fixed' ? `fixed ${ago(b.fixed_ms, now)}` : `found ${ago(b.first_ms, now)}`}`} end={<State kind={b.kind} word={b.word} />} last={k === bugs.length - 1} />
      ))}
    </div>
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
      href={to_file(file.path)} title={base(file.path)} note={file.why || `${file.lines} lines`} last={last}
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
  const homes = [...new Set([...(told.run.changed ?? []), run.home, run.file])].slice(0, 3)
  const ask = (path: string | undefined) => (path ? api('source', `head=${head}&path=${encodeURIComponent(path)}`) : '')
  const here = useAnswer<{ text: string }>(view === 'The code' ? ask(file) : '')
  const a = useAnswer<{ text: string }>(view === 'The fix' ? ask(homes[0]) : '')
  const b = useAnswer<{ text: string }>(view === 'The fix' ? ask(homes[1]) : '')
  const c = useAnswer<{ text: string }>(view === 'The fix' ? ask(homes[2]) : '')
  if (view === 'The test') {
    const probe = proof.claim?.probe ?? proof.probe
    return probe ? <Code lines={test_lines(probe)} /> : <Empty title="No test yet" body="Symbiote has not written a test that shows this bug." />
  }
  if (view === 'The fix') {
    if (!edit) return <Empty title="No fix yet" body="Symbiote has not written a fix for this bug." />
    if (homes.some((_, k) => [a, b, c][k] === undefined)) return <div class="wait" />
    return <Code lines={fix_lines(edit, new Map(homes.map((path, k) => [path, [a, b, c][k]?.text ?? ''])))} />
  }
  if (here === undefined) return <div class="wait" />
  const lines = here ? place(here.text, cites.filter((each) => each.file === file)) : []
  if (lines.length === 0) return <Empty title="No line named" body="Symbiote described this bug without naming a line." />
  return <Code lines={[{ n: null, text: file, tone: 'file' }, ...lines]} />
}
