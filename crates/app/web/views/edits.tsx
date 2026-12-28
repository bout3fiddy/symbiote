import type { Changed } from '../changes'
import { changed_in, use_changes } from '../changes'
import type { Facts } from '../facts'
import { action_of, base, many, stage_of } from '../facts'
import { to_inside } from '../links'
import { Agent, Code, Words } from '../parts'
import type { Run } from '../store'
import type { Line } from '../story'

const watched_most = 6
const shown_most = 3
const card_rows = 11
const says = [{ tone: 'cut', word: 'Taken out' }, { tone: 'add', word: 'Added' }]
const total = (all: Changed[], of: 'added' | 'cut') => all.reduce((sum, each) => sum + each[of], 0)
const said_of = (all: Changed[]) => [total(all, 'added') ? `${many(total(all, 'added'), 'line')} added` : '', total(all, 'cut') ? `${many(total(all, 'cut'), 'line')} taken out` : ''].filter(Boolean).join(', ')

function newest(rows: Line[]): Line[] {
  const last = rows.findLastIndex((row) => row.tone === 'add' || row.tone === 'cut')
  const from = Math.max(0, Math.min(last + 3, rows.length) - card_rows)
  return rows.slice(from, from + card_rows)
}

export function Changes({ facts, run, going }: { facts: Facts; run: Run; going: boolean }) {
  const text = use_changes(going && facts.going.includes(run) ? [run.id] : []).get(run.id) ?? ''
  const all = changed_in(text)
  if (!all.length) return <></>
  return (
    <section class="part">
      <div><Words kind="title">{going ? 'What it is changing' : 'What it changed'}</Words><Words kind="small" tone="quiet">{`${said_of(all)} in ${many(all.length, 'file')}. This is the agent’s own copy, the project gets it once it has passed every check.`}</Words></div>
      <div class="fresh"><Code says={says} lines={all.flatMap(({ path, rows }) => [{ n: null, text: path, tone: 'file' }, ...rows])} /></div>
    </section>
  )
}

export function Edits({ facts, narrow }: { facts: Facts; narrow: boolean }) {
  const able = facts.going.filter((run) => ['repair', 'prove'].includes(action_of(run))).sort((a, b) => Number(action_of(b) === 'repair') - Number(action_of(a) === 'repair') || a.id - b.id).slice(0, narrow ? shown_most : watched_most)
  const texts = use_changes(able.map((run) => run.id))
  const shown = able.flatMap((run) => {
    const all = changed_in(texts.get(run.id) ?? '')
    return all.length ? [{ run, all }] : []
  }).slice(0, narrow ? 2 : shown_most)
  if (!shown.length) return null
  return (
    <div class="full ruled opens">
      <div class="title"><div><Words kind="title">Code being changed</Words><Words kind="small" tone="quiet">What agents have changed in their own copies so far. Press one to see all of it.</Words></div></div>
      <div class="edits">
        {shown.map(({ run, all }) => {
          const own = all.find(({ path }) => path === run.file) ?? all.at(-1)!
          return (
            <a key={run.id} class="edit" href={to_inside('run', run.id)}>
              <div class="told"><Agent size={36} does={action_of(run) === 'repair' ? 'fix' : 'write'} wears={stage_of(run)} seed={run.id} /><div><Words firm cut>{base(own.path)}</Words><Words kind="small" tone="quiet" cut>{`${action_of(run) === 'repair' ? 'Writing a fix' : 'Writing a test'}, ${said_of(all)}`}</Words></div></div>
              <div class="code fresh"><Code says={[]} lines={newest(own.rows)} /></div>
            </a>
          )
        })}
      </div>
    </div>
  )
}
