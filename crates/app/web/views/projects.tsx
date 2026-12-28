import { useMemo } from 'preact/hooks'
import { base, facts_of, is_lost } from '../facts'
import { Crew, workers_of } from '../crew'
import { doing, points_of } from '../focus'
import { care_of, shown_of } from '../care'
import { Head } from '../head'
import { bugs_by, files_by, reading_by } from '../health'
import { root_of } from '../links'
import { Area, Empty, Project } from '../parts'
import type { Yard } from '../store'
import { useClock } from '../store'
import { Wide } from '../whole'

function health_of(yard: Yard, now: number) {
  const facts = facts_of(yard)
  const { open, claims } = bugs_by(facts, now)
  return { facts, mood: care_of(yard.project, shown_of(facts, now)).mood, open: open.length, claimed: claims.length, read: reading_by(facts, now).at(-1)!.checked, files: files_by(facts, now).map(({ file, state }) => ({ id: file.path, name: base(file.path), size: Math.max(16, file.lines), state })) }
}

function One({ health: { facts, mood, open, claimed, read, files }, first, now, narrow }: { health: ReturnType<typeof health_of>; first: boolean; now: number; narrow: boolean }) {
  const { project } = facts.yard
  const said = doing(facts, now)
  const lost = is_lost(facts.yard)
  const count = (n: number) => (lost ? '?' : n.toLocaleString('en-GB'))
  return (
    <Project
      name={project} mood={mood} kind={said.kind} word={said.word} note={said.note} first={first} href={`${root_of(project)}/home`}
      figures={[{ value: count(open), label: 'Proven bugs open' }, { value: count(claimed), label: 'Not yet proven' }, { value: files.length && !lost ? `${Math.round(read)}%` : '?', label: 'Read since last change' }]}
      needs={points_of(facts).map((p) => (p.quote ? `${p.title}: ${p.quote}` : p.title))}
    >
      {files.length > 0 && !lost ? <Crew small workers={workers_of(facts)}><Wide>{(wide) => <Area named={false} name={project} bugs={0} files={files} wide={wide} tall={narrow ? 190 : 210} small={wide < 500} />}</Wide></Crew> : <Empty title={lost ? 'Not known right now' : 'Reading the code'} body="" />}
    </Project>
  )
}

export function Projects({ yards, size }: { yards: Yard[]; size: number }) {
  const now = useClock(false)
  const list = useMemo(() => yards.map((yard) => health_of(yard, now)).sort((a, b) => b.open - a.open || b.claimed - a.claimed || (a.facts.yard.project < b.facts.yard.project ? -1 : 1)), [yards.map((y) => `${y.project}${y.version}`).join()])
  return (
    <>
      <Head title="Projects" note="Most open bugs first" />
      <div class="grid"><div class="full projects">
        {list.map((each, k) => <One key={each.facts.yard.project} health={each} first={k === 0} now={now} narrow={size < 700} />)}
        {list.length === 0 && <Empty title="Opening the projects" body="" />}
      </div></div>
    </>
  )
}
