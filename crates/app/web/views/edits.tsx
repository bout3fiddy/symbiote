import { useMemo, useRef, useState } from 'preact/hooks'
import type { Changed } from '../changes'
import { changed_in, use_changes } from '../changes'
import type { Facts } from '../facts'
import { action_of, base, many, stage_of } from '../facts'
import { api, to_inside } from '../links'
import type { Live } from '../live'
import { use_live } from '../live'
import { look_of } from '../crew'
import { said_of } from '../moves'
import { Agent, Code, Words } from '../parts'
import type { Run } from '../store'
import { useFirst } from '../store'
import type { Scene } from '../stand'
import { scene_changed, scene_of, Stand } from '../stand'
import { use_told } from './shared'

const watched_most = 6
const shown_most = 3
const tried_most = 3
const says = [{ tone: 'cut', word: 'Taken out' }, { tone: 'add', word: 'Added' }]
const total = (all: Changed[], of: 'added' | 'cut') => all.reduce((sum, each) => sum + each[of], 0)
const said_in = (all: Changed[]) => [total(all, 'added') ? `${many(total(all, 'added'), 'line')} added` : '', total(all, 'cut') ? `${many(total(all, 'cut'), 'line')} taken out` : ''].filter(Boolean).join(', ')

export function Changes({ facts, run, going }: { facts: Facts; run: Run; going: boolean }) {
  const text = use_changes(going && facts.going.includes(run) ? [run.id] : []).get(run.id) ?? ''
  const all = changed_in(text)
  if (!all.length) return <></>
  return (
    <section class="part">
      <div><Words kind="title">{going ? 'What it is changing' : 'What it changed'}</Words><Words kind="small" tone="quiet">{`${said_in(all)} in ${many(all.length, 'file')}. This is the agent’s own copy, the project gets it once it has passed every check.`}</Words></div>
      <div class="fresh"><Code says={says} lines={all.flatMap(({ path, rows }) => [{ n: null, text: path, tone: 'file' }, ...rows])} /></div>
    </section>
  )
}

function Card({ facts, run, live, all, diff }: { facts: Facts; run: Run; live: Live | undefined; all: Changed[]; diff: string }) {
  const told = use_told(run)
  const now = live?.now
  const hops = (live?.past ?? []).map((each) => each.hop).filter((each, k, past) => each.path.includes('/') && past.findIndex(({ path }) => path === each.path) === k).slice(0, tried_most)
  const own = all.find(({ path }) => path === hops[0]?.path) ?? all.find(({ path }) => path === run.file) ?? all.at(-1)
  const is_own = own !== undefined && (!hops[0] || own.path === hops[0].path || now?.verb === 'Writing' || now?.verb === 'Testing')
  const source = useFirst<{ text: string }>(told && !is_own ? hops.map(({ path }) => api('source', `head=${told.run.run.base.head}&path=${encodeURIComponent(path)}`)) : [])
  const [hop, text] = source ? [hops[source.at], source.value.text] : []
  const fresh = useMemo(() => (is_own ? { path: own.path, scene: scene_changed(own.rows, own.path) } : hop && text !== undefined ? { path: hop.path, scene: scene_of(text, hop, hop.path) } : null), [is_own ? `${own.path}\n${diff}` : text, hop?.nr, hop?.from, hop?.word, hop?.path])
  const kept = useRef<{ path: string; scene: Scene } | null>(null)
  if (fresh) kept.current = fresh
  const scene = kept.current?.scene
  const path = kept.current?.path ?? run.file
  const area = facts.by_path.get(path)?.area
  return (
    <a class="edit" href={to_inside('run', run.id)}>
      <div><Words firm cut>{`${base(path)}${area ? ` in ${area}` : ''}`}</Words><Words kind="small" tone="work" cut>{now ? said_of(now) : `${stage_of(run)} stage`}</Words><Words kind="small" tone="quiet" cut>{all.length ? said_in(all) : `${stage_of(run)} stage, nothing changed`}</Words></div>
      {scene?.rows.length ? <Stand key={scene.key} scene={scene} does={now ? look_of(now.verb, stage_of(run)) : stage_of(run)} wears={stage_of(run)} seed={run.id} /> : <div class="stand"><span class="worker resting"><Agent size={44} does={stage_of(run)} wears={stage_of(run)} seed={run.id} /></span>{scene?.none && <span class="none"><Words kind="small" tone="quiet">{scene.none}</Words></span>}</div>}
    </a>
  )
}

const order = ['repair', 'prove']
const rank = (run: Run) => (order.indexOf(action_of(run)) + 3) % 3 || 3

export function InCode({ facts, narrow }: { facts: Facts; narrow: boolean }) {
  const first = narrow ? 2 : shown_most
  const [more, grow] = useState(0)
  const lives = use_live(facts)
  const able = facts.going.filter((run) => order.includes(action_of(run))).sort((a, b) => rank(a) - rank(b) || a.id - b.id).slice(0, watched_most)
  const texts = use_changes(able.map((run) => run.id))
  const all = facts.going.flatMap((run) => {
    const changed = changed_in(texts.get(run.id) ?? '')
    return changed.length || lives.get(run.id)?.past.some(({ hop }) => hop.path.includes('/')) ? [{ run, changed }] : []
  }).sort((a, b) => Number(b.changed.length > 0) - Number(a.changed.length > 0) || rank(a.run) - rank(b.run) || a.run.id - b.run.id)
  if (!facts.going.length) return null
  return (
    <div class="full ruled opens">
      <div class="title"><div><Words kind="title">Agents in the code</Words><Words kind="small" tone="quiet">Each agent stands in the code it has open, in blue. Orange and green lines are its own changes. Press one to look over its shoulder.</Words></div></div>
      {all.length ? <div class="edits">{all.slice(0, first + more).map(({ run, changed }) => <Card key={run.id} facts={facts} run={run} live={lives.get(run.id)} all={changed} diff={texts.get(run.id) ?? ''} />)}</div> : <div class="wait" />}
      {all.length > first + more && <button class="more" onClick={() => grow(more + first)}><Words kind="small" firm>{`Show more of ${many(all.length, 'agent')}`}</Words></button>}
    </div>
  )
}
