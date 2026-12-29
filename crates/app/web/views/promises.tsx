import { useMemo } from 'preact/hooks'
import type { Facts } from '../facts'
import { base, many } from '../facts'
import type { Kind } from '../invariants'
import { to_inside, to_run, to_view } from '../links'
import { Bench, Face, Words } from '../parts'
import type { Run } from '../store'
import { short } from '../text'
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
  const most = narrow ? 1 : 3
  const is_shown = new Set(writers.slice(0, most).map(({ run }) => run.id))
  const groups = [
    { name: 'Reading documents', seats: doing('read', 'read', (run) => base(run.file)) },
    { name: 'Working out rules', seats: doing('derive', 'read', promise).filter(({ id }) => !is_shown.has(id)) },
    { name: 'Finding the files a rule needs', seats: doing('find', 'check', rule) },
    ...(rest.length ? [{ name: 'Running the simulator', seats: rest }] : []),
  ]
  const broken = of('open')
  return (
    <div class="full ruled opens">
      <div class="title">
        <div><Words kind="title">Agents on the rules</Words><Words kind="small" tone="quiet">They read the documents and write down what the project must always do. The rules written last are shown when nobody is writing.</Words></div>
        {found && rules.length > 0 && <a class="told" href={to_view('rules')}><Face mood={broken ? 'bad' : of('bare') ? 'bare' : 'good'} size={36} /><div><Words firm tone={broken ? 'bug' : 'ink'}>{`${broken} broken`}</Words><Words kind="small" tone="quiet">{`of ${many(rules.length, 'rule')}`}</Words></div></a>}
      </div>
      <Writers writers={writers} rules={rules} books={found?.books ?? []} promise={promise} most={most} />
      {groups.some(({ seats }) => seats.length) && <Bench small={narrow} groups={groups.filter(({ seats }) => seats.length)} />}
    </div>
  )
}
