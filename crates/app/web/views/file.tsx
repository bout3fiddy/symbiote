import type { Facts } from '../facts'
import { ago, base, ending, many, money, spent, stage_of, why_near } from '../facts'
import { Head } from '../head'
import { is_from, touched } from '../invariants'
import { fn_token, to_file, to_inside, to_run, to_view } from '../links'
import { Bars, Columns, Empty, Figure, Lines, Panel, Prose, Row, Uses, Words } from '../parts'
import { Probe } from '../probe'
import { told as prose } from '../text'
import { More, RuleRows, Unread, use_rules } from './invariants'
import { BugRows, FileState, day_name, use_past, use_told } from './shared'

export function FileView({ facts, path, now }: { facts: Facts; path: string; now: number }) {
  const file = facts.by_path.get(path)
  const found = use_rules(facts)
  const held = found?.rules.filter((r) => r.files.some((f) => f.path === path)) ?? []
  const own = found?.rules.filter((r) => r.kind !== 'quiet' && r.behaviour?.id !== 0 && is_from(path, r)) ?? []
  const past = use_past(path)
  const days = past?.days ?? []
  const labels = days.map((d) => day_name(d.day))
  const bugs = facts.bugs.filter((b) => b.file === path).sort((a, b) => b.last_ms - a.last_ms)
  const runs = facts.every.filter((r) => r.file === path).reverse()
  const noted = runs.find((r) => r.noted)
  const told = use_told(noted)
  const near = facts.near.get(path) ?? []
  const top = Math.max(1, ...(past?.functions ?? []).map((f) => f.branches))
  const going = facts.going.find((r) => r.file === path)
  const item = (n: { path: string }) => ({ name: base(n.path), note: facts.by_path.get(n.path)?.area ?? '', state: facts.by_path.get(n.path)?.state ?? 'bare', href: to_file(n.path) })
  const before = near.filter((n) => n.used)
  const after = near.filter((n) => n.uses)
  const beside = near.filter((n) => !n.used && !n.uses).slice(0, 4)
  const known = !file ? '' : file.checks ? `, checked ${ago(file.checked_ms, now)}` : ', not checked yet'
  return (
    <>
    <Head title={base(path)} back="The code" to={to_view('home')} live={Boolean(going)} note={going ? `Being worked on, ${stage_of(going).toLowerCase()} stage` : `In ${path.slice(0, path.lastIndexOf('/')) || 'the top folder'}${known}`} bugs={file?.open ? many(file.open, 'open bug') : ''} />
    <div class="grid">
      <div class="full">
        {file && (
          <div class="figures">
            <Figure value={String(file.risk)} label="risk out of 100" tone={file.risk >= 70 ? 'bug' : 'ink'} />
            <Figure value={file.lines.toLocaleString('en-GB')} label="lines of code" />
            <Figure value={String(file.month)} label="edits this month" />
            <Figure value={String(file.checks)} label={file.checks === 1 ? 'check' : 'checks'} />
          </div>
        )}
      </div>
      {own.length > 0 && (
        <div class="full">
          <Panel title="Rules from this file" note={`Agents read it and wrote down ${many(own.length, 'rule')}. The program must always keep them.`}>
            <RuleRows rules={own} note={(r) => (r.files_total ? `Kept by ${touched([r])}` : 'No files found for it yet')} />
          </Panel>
        </div>
      )}
      {(file || near.length > 0) && <div class="half">
        <Panel title="How it connects" note={`${many(before.length, 'file')} ${before.length === 1 ? 'uses' : 'use'} it, and it uses ${many(after.length, 'file')}.${before.length > 5 || after.length > 5 ? ' The closest ones are shown.' : ''}`}>
          <Uses name={base(path)} before={before.slice(0, 5).map(item)} after={after.slice(0, 5).map(item)} stacked={innerWidth < 700} />
          {beside.length > 0 && <div class="list"><Words kind="small" firm>Often changed or read together with it</Words>{beside.map((n, k) => <Row key={n.path} href={to_file(n.path)} title={base(n.path)} note={why_near(n)} end={<FileState file={facts.by_path.get(n.path)} />} last={k === beside.length - 1} />)}</div>}
        </Panel>
      </div>}
      {(file || noted || bugs.length > 0) && <div class="half">
        <Panel title="What Symbiote knows" note={noted ? `Its own notes from the check ${ago(noted.finished_ms ?? noted.started_ms, now)}.` : ''}>
          {!noted ? <Empty title="No notes yet" body="Symbiote writes down what it looked at each time it reads a file and finds nothing wrong." /> : told === undefined ? <div class="wait" /> : <div class="read"><Prose blocks={prose(told?.run.covered ?? '', 2000)} /></div>}
        </Panel>
        <Panel title="Bugs" note="Newest first.">
          {bugs.length ? <BugRows bugs={bugs} now={now} area_of={() => ''} /> : <Empty title="No bug found here" body={file?.checks ? `Checked ${ago(file.checked_ms, now)}.` : 'Symbiote has not read this file yet.'} />}
        </Panel>
      </div>}
      {(found === null || held.length > 0) && (
        <div class="full">
          <Panel title="What must hold here" note={found ? `${many(held.length, 'invariant')} ${held.length === 1 ? 'touches' : 'touch'} this file.` : ''}>
            {found ? <RuleRows rules={held} note={(r) => r.files.find((f) => f.path === path)!.why} /> : <Unread />}
            <More count={found?.more ?? 0} one="invariant" />
          </Panel>
        </div>
      )}
      {(days.length > 1 || past === undefined && file) && <div class="half">
        <Panel title="Hardest function" note="Ways through the most tangled function in the file, day by day. Above 20 is hard to test.">
          {days.length > 1 ? <Probe count={days.length}>{(at) => <Lines at={at} height={150} unit="paths" labels={labels} series={[{ name: 'Paths', tone: 'plain', values: days.map((d) => d.hardest) }]} />}</Probe> : <div class="wait" />}
        </Panel>
      </div>}
      {(days.length > 0 || past === undefined && file) && <div class="half">
        <Panel title="Edits" note="Each day the file changed. Green marks fixes.">
          {days.length > 0 ? <Probe count={days.length}>{(at) => <Columns at={at} height={150} names={[{ name: 'Edits', tone: 'dim' }, { name: 'Fixes', tone: 'good' }]} columns={days.map((d, k) => ({ name: labels[k]!, parts: [{ value: d.edits - d.fixes, tone: 'dim' }, { value: d.fixes, tone: 'good' }] }))} />}</Probe> : <div class="wait" />}
        </Panel>
      </div>}
      {(past?.functions.length || past === undefined && file) && <div class="half">
        <Panel title="Functions" note="The most tangled ones, by ways through them. Press one to see where they are.">
          {past?.functions.length ? <Bars rows={past.functions.slice(0, 8).map((f) => ({ name: f.name, said: `${f.branches} paths, line ${f.line}`, href: to_inside('fn', fn_token(path, f)), parts: [{ share: f.branches / top, tone: f.branches > 20 ? 'bug' : 'plain' }] }))} /> : <div class="wait" />}
        </Panel>
      </div>}
      {runs.length > 0 && (
        <div class="half">
          <Panel title="Runs" note={`${many(runs.length, 'run')}, ${money(runs.reduce((sum, r) => sum + spent(r), 0))} in all.`}>
            <div class="list">{runs.slice(0, 6).map((r, k) => <Row key={r.id} href={to_run(r.id)} title={ending(r, facts.yard.active.includes(r.id))} note={r.end.kind === 'clean' ? '' : r.title ?? ''} end={<Words kind="small" tone="quiet">{ago(r.finished_ms ?? r.started_ms, now)}</Words>} last={k === Math.min(6, runs.length) - 1} />)}</div>
          </Panel>
        </div>
      )}
    </div>
    </>
  )
}
