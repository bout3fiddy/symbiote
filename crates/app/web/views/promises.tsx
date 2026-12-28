import { useMemo } from 'preact/hooks'
import type { Facts } from '../facts'
import { base, many } from '../facts'
import type { Kind } from '../invariants'
import { blocks_of, kinds, words } from '../invariants'
import { to_inside, to_run, to_view } from '../links'
import { Area, Bench, Face, Key, State, Words } from '../parts'
import type { Run } from '../store'
import { short } from '../text'
import { Wide } from '../whole'
import { use_live, use_writing } from '../live'
import { rules_in, said_of } from '../moves'
import { use_rules } from './invariants'
import { Writers } from './writers'

const said_most = 150
const on = (run: Run) => run.steps.at(-1)?.action ?? ''

export function Promises({ facts, narrow }: { facts: Facts; narrow: boolean }) {
  const found = use_rules(facts)
  const rules = useMemo(() => (found?.rules ?? []).filter((rule) => rule.kind !== 'quiet' && rule.behaviour?.id !== 0), [found])
  const by_id = useMemo(() => new Map((found?.rules ?? []).map((rule) => [rule.id, rule])), [found])
  const of = (kind: Kind) => rules.filter((rule) => rule.kind === kind).length
  const doing = (action: string, does: string, said: (run: Run) => string) => facts.learning.filter((run) => on(run) === action).map((run) => ({ id: run.id, does, said: said(run), href: to_inside('run', run.id) }))
  const lives = use_live(facts)
  const now_doing = (run: Run) => {
    const live = lives.get(run.id)
    return live ? said_of(live.now) : run.file === '.' ? 'Starting to read the project' : `Starting on ${base(run.file)}`
  }
  const promise = (run: Run) => short((run.about ? found?.promises.get(run.about)?.words : '') || now_doing(run), said_most)
  const rule = (run: Run) => short((run.about ? by_id.get(run.about)?.words : '') || now_doing(run), said_most)
  const rest = facts.learning.filter((run) => !['read', 'derive', 'find'].includes(on(run))).map((run) => ({ id: run.id, does: 'test', said: 'Running the simulator', href: to_run(run.id) }))
  const texts = use_writing(facts)
  const writers = facts.learning.flatMap((run) => (on(run) === 'derive' && rules_in(texts.get(run.id) ?? '').length ? [{ run, text: texts.get(run.id)! }] : []))
  const most = narrow ? 2 : 3
  const is_shown = new Set(writers.slice(0, most).map(({ run }) => run.id))
  const groups = [
    { name: 'Reading documents', seats: doing('read', 'read', (run) => base(run.file)) },
    { name: 'Working out rules', seats: doing('derive', 'read', promise).filter(({ id }) => !is_shown.has(id)) },
    { name: 'Finding the files a rule needs', seats: doing('find', 'check', rule) },
    ...(rest.length ? [{ name: 'Running the simulator', seats: rest }] : []),
  ]
  const looked = new Set(facts.learning.filter((run) => on(run) === 'find').map((run) => String(run.about)))
  const blocks = blocks_of(rules).map((block) => (looked.has(block.id) ? { ...block, state: 'working' } : block))
  const broken = of('open')
  const press = (e: MouseEvent) => {
    const id = (e.target as Element).closest('[data-file]')?.getAttribute('data-file')
    if (id) location.hash = to_inside('rule', id)
  }
  return (
    <div class="full">
      <div class="full title">
        <div><Words kind="title">Rules</Words><Words kind="small" tone="quiet">What the project must always do. Agents read the documents, write rules down, then try to break them.</Words></div>
        {found && rules.length > 0 && <a class="told" href={to_view('invariants')}><Face mood={broken ? 'bad' : of('bare') ? 'bare' : 'good'} size={36} /><div><Words firm tone={broken ? 'bug' : 'ink'}>{`${broken} broken`}</Words><Words kind="small" tone="quiet">{`of ${many(rules.length, 'rule')}`}</Words></div></a>}
      </div>
      <Writers writers={writers} rules={rules} books={found?.books ?? []} promise={promise} most={most} />
      <Bench small={narrow} groups={narrow && groups.some(({ seats }) => seats.length) ? groups.filter(({ seats }) => seats.length) : groups} />
      {rules.length > 0 && <>
        <div class="tiles wall" onClick={press}><Wide>{(wide) => <Area named={false} name="Rules" bugs={0} files={blocks} wide={wide} tall={narrow ? 170 : 124} />}</Wide></div>
        <div class="under"><Key>{kinds.filter((kind) => of(kind)).map((kind) => <State key={kind} kind={kind} word={`${words[kind]} ${of(kind)}`} />)}</Key><Words kind="small" tone="quiet">Each block is a rule. Press one to see what breaks it.</Words></div>
      </>}
    </div>
  )
}
