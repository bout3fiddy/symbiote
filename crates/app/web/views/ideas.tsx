import { useRef } from 'preact/hooks'
import type { Facts } from '../facts'
import { Head } from '../head'
import { api, to_view } from '../links'
import { Choice, Empty, Row, State, Words } from '../parts'
import { useAnswer } from '../store'
import { List } from './invariants'
import { day_name } from './shared'

type Idea = { id: string; idea: string; from: string; state: 'working' | 'next' | 'live' | 'later' | 'dropped'; since: string; why: string | null }
type Ideas = { updated_ms: number; ideas: Idea[] }

const again_ms = 120_000
const first_shown = 5
const lists = [['open', 'Now and next', ['working', 'next']], ['live', 'In use', ['live']], ['later', 'Later', ['later']], ['dropped', 'Dropped', ['dropped']]] as const
const names = { working: 'Being worked on', next: 'Next', live: 'In use', later: 'Later', dropped: 'Dropped' }
const marks = { working: 'working', next: 'bare', live: 'fixed', later: 'bare', dropped: 'quiet' } as const

function use_ideas(project: string, now: number): Idea[] | undefined {
  const got = useAnswer<Ideas>(api('ideas', `at=${Math.floor(now / again_ms)}`))
  const last = useRef<{ project: string; ideas: Idea[] } | null>(null)
  if (got !== undefined) last.current = { project, ideas: got?.ideas ?? [] }
  return last.current?.project === project ? last.current.ideas : undefined
}

const day_of = (since: string) => (Number.isNaN(Date.parse(since)) ? since : day_name(since.slice(0, 10)))
const said = ({ from, since, why }: Idea) => [why, `From ${from[0]!.toUpperCase()}${from.slice(1)}, ${day_of(since)}`].filter(Boolean).join(' ')
const in_list = (ideas: Idea[], states: readonly string[]) =>
  ideas.filter(({ state }) => states.includes(state)).sort((a, b) => states.indexOf(a.state) - states.indexOf(b.state) || b.since.localeCompare(a.since))

const Rows = ({ ideas, first }: { ideas: Idea[]; first: number }) =>
  <List stacked items={ideas} first={first} row={(each, last) => <Row key={each.id} title={each.idea} note={said(each)} end={<State kind={marks[each.state]} word={names[each.state]} />} last={last} />} />

export function IdeasNow({ facts, now }: { facts: Facts; now: number }) {
  const all = use_ideas(facts.yard.project, now) ?? []
  if (!all.length) return null
  const open = in_list(all, lists[0][2])
  const shown = open.length ? open : in_list(all, lists[1][2])
  return (
    <div class="full ruled opens">
      <div class="title"><div><Words kind="title">Ideas</Words><Words kind="small" tone="quiet">What is being worked on and what comes next, with the reason below each.</Words></div></div>
      <Rows ideas={shown.slice(0, first_shown)} first={first_shown} />
      <div class="foot plainly"><a class="link" href={to_view('ideas')}><Words kind="small" firm>{`All ${all.length} ideas`}</Words></a></div>
    </div>
  )
}

export function IdeasView({ facts, kind, now }: { facts: Facts; kind: string; now: number }) {
  const all = use_ideas(facts.yard.project, now)
  const at = lists.find(([id]) => id === kind) ?? lists[0]
  const shown = in_list(all ?? [], at[2])
  return (
    <>
      <Head title="Ideas" back="Home" to={to_view('home')} note="Every idea for this project, where it stands and why." />
      <div class="grid">
        <div class="full">
          <Choice options={lists.map(([, name]) => name)} value={at[1]} hrefs={lists.map(([id]) => to_view(`ideas/${id}`))} counts={lists.map(([, , states]) => in_list(all ?? [], states).length)} />
          {all === undefined ? <div class="wait" /> : shown.length ? <Rows ideas={shown} first={40} /> : <Empty title="None here" body="Ideas move between these lists as they are tried." />}
        </div>
      </div>
    </>
  )
}
