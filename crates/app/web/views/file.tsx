import type { Spot } from '../chart'
import { sky_of_one } from '../chart'
import type { Facts } from '../facts'
import { ago, base, ending, many, money, spent, why_near } from '../facts'
import { to_area, to_file, to_run } from '../links'
import { Back, Bars, Columns, Empty, Figure, Lines, Panel, Row, State, Words } from '../parts'
import { Probe } from '../probe'
import { SkyOf } from '../sky'
import { BugRows, FileState, day_name, use_past, use_told } from './shared'

export function FileView({ facts, path, now }: { facts: Facts; path: string; now: number }) {
  const file = facts.by_path.get(path)
  const past = use_past(path)
  const days = past?.days ?? []
  const labels = days.map((d) => day_name(d.day))
  const bugs = facts.bugs.filter((b) => b.file === path).sort((a, b) => b.last_ms - a.last_ms)
  const runs = facts.runs.filter((r) => r.file === path).reverse()
  const noted = runs.find((r) => r.noted)
  const told = use_told(noted)
  const near = facts.near.get(path) ?? []
  const go = (node: Spot | undefined) => {
    if (node?.href) location.hash = node.href
  }
  const top = Math.max(1, ...(past?.functions ?? []).map((f) => f.branches))
  const kind = !file || file.state === 'working' ? 'working' : (file.state as 'open' | 'fixed' | 'checked' | 'bare')
  return (
    <div class="grid">
      <div class="full head">
        <Back to={file?.area ?? 'Code'} href={to_area('code', file?.area ?? '')} />
        <div class="title"><Words kind="figure">{base(path)}</Words>{file && <State kind={kind} />}</div>
        <Words kind="small" tone="quiet">{path}</Words>
        {file && (
          <div class="figures">
            <Figure value={String(file.risk)} label="risk out of 100" tone={file.risk >= 70 ? 'breach' : 'text'} />
            <Figure value={file.lines.toLocaleString('en-GB')} label="lines of code" />
            <Figure value={String(file.month)} label="edits this month" />
            <Figure value={String(file.checks)} label={file.checks === 1 ? 'check' : 'checks'} />
          </div>
        )}
      </div>
      <div class="half">
        <Panel title="Works with" note="The files closest to this one. Brighter lines are links Symbiote traced itself.">
          {near.length ? <SkyOf make={(wide) => sky_of_one(facts, path, near, wide, 330)} on={[facts.yard.map, path]} chosen="" choose={go} /> : <Empty title="No link found yet" body="Nothing imports this file, and it has not changed or been traced together with another." />}
          <div class="list">{near.slice(0, 4).map((n, k) => <Row key={n.path} href={to_file(n.path)} title={base(n.path)} note={why_near(n)} end={<FileState file={facts.by_path.get(n.path)} />} last={k === Math.min(4, near.length) - 1} />)}</div>
        </Panel>
      </div>
      <div class="half">
        <Panel title="What Symbiote knows" note={noted ? `Its own notes from the check ${ago(noted.finished_ms ?? noted.started_ms, now)}.` : ''}>
          {!noted ? <Empty title="No notes yet" body="Symbiote writes down what it looked at each time it reads a file and finds nothing wrong." /> : told === undefined ? <div class="wait" /> : <div class="read"><Words>{told?.run.covered ?? ''}</Words></div>}
        </Panel>
        <Panel title="Bugs" note="Newest first.">
          {bugs.length ? <BugRows bugs={bugs} now={now} area_of={() => ''} /> : <Empty title="No bug found here" body={file?.checks ? `Checked ${ago(file.checked_ms, now)}.` : 'Symbiote has not read this file yet.'} />}
        </Panel>
      </div>
      <div class="half">
        <Panel title="Hardest function" note="Ways through the most tangled function in the file, day by day. Above 20 is hard to test.">
          {days.length > 1 ? <Probe count={days.length}>{(at) => <Lines at={at} height={150} unit="paths" labels={labels} series={[{ name: 'Paths', tone: 'hull', values: days.map((d) => d.hardest) }]} />}</Probe> : past === undefined ? <div class="wait" /> : <Empty title="No history yet" body="The file has only ever changed on one day." />}
        </Panel>
      </div>
      <div class="half">
        <Panel title="Edits" note="Each day the file changed. Blue marks fixes.">
          {days.length > 0 ? <Probe count={days.length}>{(at) => <Columns at={at} height={150} names={[{ name: 'Edits', tone: 'hull-dim' }, { name: 'Fixes', tone: 'sealed' }]} columns={days.map((d, k) => ({ name: labels[k]!, parts: [{ value: d.edits - d.fixes, tone: 'hull-dim' }, { value: d.fixes, tone: 'sealed' }] }))} />}</Probe> : <div class="wait" />}
        </Panel>
      </div>
      <div class="half">
        <Panel title="Functions" note="The most tangled ones, by ways through them.">
          {past?.functions.length ? <Bars rows={past.functions.slice(0, 8).map((f) => ({ name: f.name, said: `${f.branches} paths, line ${f.line}`, href: '', parts: [{ share: f.branches / top, tone: f.branches > 20 ? 'breach' : 'hull' }] }))} /> : <div class="wait" />}
        </Panel>
      </div>
      {runs.length > 0 && (
        <div class="half">
          <Panel title="Runs" note={`${many(runs.length, 'run')}, ${money(runs.reduce((sum, r) => sum + spent(r), 0))} in all.`}>
            <div class="list">{runs.slice(0, 6).map((r, k) => <Row key={r.id} href={to_run(r.id)} title={ending(r, facts.yard.active.includes(r.id))} note={r.outcome === 'no_finding' ? '' : r.title ?? ''} end={<Words kind="small" tone="quiet">{ago(r.finished_ms ?? r.started_ms, now)}</Words>} last={k === Math.min(6, runs.length) - 1} />)}</div>
          </Panel>
        </div>
      )}
    </div>
  )
}
