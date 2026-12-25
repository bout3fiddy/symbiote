import { useMemo } from 'preact/hooks'
import type { Facts } from '../facts'
import { base, facts_of, is_lost, many, stage_of } from '../facts'
import type { Point } from '../focus'
import { by_need, doing, points_of } from '../focus'
import { Head } from '../head'
import { root_of } from '../links'
import { Area, Empty, Project } from '../parts'
import type { Yard } from '../store'
import { useClock } from '../store'
import { Wide } from '../whole'

function every(facts: Facts) {
  const stages = new Map(facts.going.map((run) => [run.file, stage_of(run)]))
  return facts.files.map((f) => ({ id: f.path, name: base(f.path), size: Math.max(16, f.lines), state: f.state === 'fixed' ? 'checked' : f.state, stage: stages.get(f.path) ?? '' }))
}

function One({ facts, points, first, now, narrow }: { facts: Facts; points: Point[]; first: boolean; now: number; narrow: boolean }) {
  const files = useMemo(() => every(facts), [facts])
  const open = facts.bugs.filter((b) => b.kind === 'open' || b.kind === 'ready').length
  const seen = facts.files.filter((f) => f.checks > 0).length
  const figures = facts.every.length && !is_lost(facts.yard) ? [
    { value: String(open), label: open === 1 ? 'open bug' : 'open bugs', tone: open ? 'bug' as const : 'ink' as const },
    { value: String(facts.bugs.filter((b) => b.kind === 'fixed').length), label: 'fixed', tone: 'ink' as const },
    { value: facts.files.length ? `${Math.round((100 * seen) / facts.files.length)}%` : '0%', label: 'checked', tone: 'ink' as const },
  ] : []
  const said = doing(facts, now)
  return (
    <Project
      name={facts.yard.project} kind={said.kind} word={said.word} note={said.note} first={first} figures={figures} href={`${root_of(facts.yard.project)}/home`}
      needs={points.map((p) => (p.quote ? `${p.title}: ${p.quote}` : p.title))} calm={facts.every.length ? 'Nothing needs you.' : 'The code is mapped, but no file has been read.'}
    >
      {files.length > 0 ? <Wide>{(wide) => <Area named={false} name={facts.yard.project} bugs={0} files={files} wide={wide} tall={first ? (narrow ? 190 : 230) : 110} small={wide < 500 && facts.going.length === 0} />}</Wide> : <Empty title="Reading the code" body="Every file shows here in a moment." />}
    </Project>
  )
}

export function Projects({ yards, count, size }: { yards: Yard[]; count: number; size: number }) {
  const now = useClock(false)
  const list = useMemo(() => by_need(yards.map(facts_of).map((facts) => ({ facts, points: points_of(facts, now) }))), [yards.map((y) => `${y.project}${y.version}`).join()])
  const needs = list.reduce((sum, each) => sum + each.points.length, 0)
  const where = list.filter((each) => each.points.length > 0).length
  return (
    <>
      <Head title="Projects" note="Most in need of you first" bugs={needs ? `${many(needs, 'thing')} to look at, in ${where} of ${many(count, 'project')}` : ''} />
      <div class="grid"><div class="full projects">
        {list.map((each, k) => <One key={each.facts.yard.project} facts={each.facts} points={each.points} first={k === 0} now={now} narrow={size < 700} />)}
        {list.length === 0 && <Empty title="Opening the projects" body="Reading every run so far." />}
      </div></div>
    </>
  )
}
