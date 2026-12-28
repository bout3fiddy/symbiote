import type { Facts } from '../facts'
import { base, many } from '../facts'
import { written_by } from '../invariants'
import { to_file, to_inside } from '../links'
import { Empty, Panel, Prose, Row, Words } from '../parts'
import type { Run } from '../store'
import type { Told } from '../story'
import { told as prose } from '../text'
import { RuleRows, use_rules } from './invariants'

export function Lesson({ facts, run, told }: { facts: Facts; run: Run; told: Told | null | undefined }) {
  const found = use_rules(facts)
  const action = run.steps[0]?.action ?? ''
  const going = facts.yard.active.includes(run.id)
  if (!found) return <div class="full"><div class="wait" /></div>
  const start = run.about ? found.promises.get(run.about) : undefined
  const rule = action === 'find' ? found.rules.find((each) => each.id === run.about) : undefined
  const wrote = action === 'derive' ? written_by(run, found.rules, start) : []
  const promises = action === 'read' ? found.behaviours.filter((each) => each.source === run.file) : []
  const source = start?.source || (run.file === '.' ? '' : run.file)
  const words = rule?.words ?? start?.words ?? ''
  const said = told?.run.covered ?? ''
  return (
    <>
      {going && <div class="full"><Row href={to_inside('run', run.id)} title="Watch this agent" note="What it has open and what it writes, a few seconds late." end={<span />} last /></div>}
      {words && <div class="full">
        <Panel title={action === 'find' ? 'The rule it worked on' : 'What it started from'} note={source ? `From ${base(source)}.` : ''}>
          <div class="read"><Words>{words}</Words></div>
          {start?.quote && <div class="read"><Words kind="small" tone="quiet">{`“${start.quote}”`}</Words></div>}
          {source && <Row href={to_file(source)} title={base(source)} note={source} end={<span />} last />}
        </Panel>
      </div>}
      <div class="full">
        {action === 'derive' && <Panel title="Rules it wrote" note={wrote.length ? `${many(wrote.length, 'rule')} the program must always keep.` : ''}>
          {wrote.length ? <RuleRows rules={wrote} note={(each) => (each.files_total ? `${many(each.files_total, 'file')} found for it` : 'No files found for it yet')} /> : <Empty title={going ? 'No rule yet' : 'No rule from this run'} body={going ? 'Its rules show here once Symbiote has checked them.' : 'The reason is below, if the agent gave one.'} />}
        </Panel>}
        {action === 'find' && <Panel title="Files it found" note="Where the program keeps this rule.">
          {rule?.files.length ? <div class="list">{rule.files.map((file, k) => <Row key={file.path} href={to_file(file.path)} title={base(file.path)} note={file.why} end={<span />} last={k === rule.files.length - 1} />)}</div> : <Empty title={going ? 'No files yet' : 'No files known'} body={going ? 'They show here once the agent has found them.' : rule ? 'Symbiote keeps no files for this rule now.' : 'The rule this run worked on is not listed any more.'} />}
        </Panel>}
        {action === 'read' && <Panel title="Promises it found" note={promises.length ? `${many(promises.length, 'promise')} in this document.` : ''}>
          {promises.length ? <div class="list">{promises.slice(0, 12).map((each, k, all) => <Row key={each.id} href="" title={each.words} note={each.invariants ? many(each.invariants, 'rule') : 'No rule yet'} end={<span />} last={k === all.length - 1} />)}</div> : <Empty title={going ? 'Still reading' : 'No promise from this document'} body={going ? 'Its promises show here when it is done.' : 'Nothing in it says what the program must do.'} />}
        </Panel>}
        {said && <Panel title="What it noted" note="The agent's own words."><div class="read"><Prose blocks={prose(said, 1200)} /></div></Panel>}
      </div>
    </>
  )
}
