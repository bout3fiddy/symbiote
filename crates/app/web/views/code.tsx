import { useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { base, many } from '../facts'
import { Head } from '../head'
import { to_area, to_file, to_view } from '../links'
import { Bars, Choice, Empty, Field, Lines, Panel, Row, Scatter, Words } from '../parts'
import { Probe } from '../probe'
import { Sides } from './invariants'
import { day_name, FileRow, FileState } from './shared'

export function CodeView({ facts, area: asked }: { facts: Facts; area: string }) {
  const area = facts.areas.includes(asked) ? asked : ''
  const [find, seek] = useState('')
  const [more, grow] = useState(innerWidth < 700 ? 6 : 11)
  const [near, reach] = useState('')
  const inside = facts.files.filter((f) => !area || f.area === area)
  const wanted = find.trim().toLowerCase()
  const listed = inside.filter((f) => !wanted || f.path.toLowerCase().includes(wanted)).sort((a, b) => b.risk - a.risk || b.lines - a.lines)
  const days = facts.yard.code?.days ?? []
  const most = Math.max(1, ...facts.areas.map((name) => facts.files.filter((f) => f.area === name).reduce((sum, f) => sum + f.lines, 0)))
  const areas = facts.areas.map((name) => {
    const files = facts.files.filter((f) => f.area === name)
    const lines = (test: (state: string) => boolean) => files.filter((f) => test(f.state)).reduce((sum, f) => sum + f.lines, 0)
    const all = lines(() => true)
    return {
      name, all, href: to_area('code', name === area ? '' : name), said: `${many(files.reduce((sum, f) => sum + f.open, 0), 'open bug')}, ${many(files.length, 'file')}`,
      parts: [{ share: lines((s) => s === 'open') / most, tone: 'bug' }, { share: lines((s) => s !== 'open' && s !== 'bare') / most, tone: 'good' }, { share: lines((s) => s === 'bare') / most, tone: 'bare' }],
    }
  }).sort((a, b) => b.all - a.all)
  const top_x = Math.sqrt(Math.max(1, ...inside.map((f) => f.month)))
  const top_y = Math.sqrt(Math.max(1, ...inside.map((f) => f.hardest?.branches ?? 0)))
  const dots = inside.map((f) => ({ id: f.path, x: Math.sqrt(f.month) / top_x, y: Math.sqrt(f.hardest?.branches ?? 0) / top_y, tone: f.open ? 'bug' : f.fixed ? 'good' : 'dim' }))
  const close = facts.by_path.get(near) ?? listed[0]
  const pick = (e: PointerEvent) => {
    const field = (e.currentTarget as HTMLElement).querySelector('[layer-name="Field"]')!.getBoundingClientRect()
    const [x, y] = [(e.clientX - field.left) / field.width, 1 - (e.clientY - field.top) / field.height]
    const best = dots.reduce((a, d) => {
      const far = ((d.x - x) * field.width) ** 2 + ((d.y - y) * field.height) ** 2
      return far < a.far ? { id: d.id, far } : a
    }, { id: '', far: Infinity })
    if (best.id) reach(best.id)
  }
  if (!facts.yard.code) return <Empty title="Reading the code" body="This takes a few seconds the first time." />
  const seen = inside.filter((f) => f.checks > 0).length
  return (
    <>
    <Head title={area || 'Code'} back={area ? 'Code' : ''} to={to_view('code')} note={`${many(inside.length, 'file')}, ${Math.round((100 * seen) / Math.max(1, inside.length))}% checked`} bugs={many(inside.reduce((sum, f) => sum + f.open, 0), 'open bug')} />
    <div class="grid">
      <div class="full">
        <Sides value="Files" />
        <Choice options={['All', ...areas.map((a) => a.name)]} value={area || 'All'} hrefs={[to_view('code'), ...areas.map((a) => to_area('code', a.name))]} />
      </div>
      <div class="wide">
        <Panel title="Files most likely to break" note="Out of 100: open bugs count 40, the hardest function 30, edits this month 30. The line is the hardest function over time.">
          <div onInput={(e) => (seek((e.target as HTMLInputElement).value), grow(11))}><Field hint={`Find one of ${many(inside.length, 'file')}`} /></div>
          <div class="list">{listed.slice(0, more).map((f, k) => <FileRow key={f.path} file={f} last={k === Math.min(more, listed.length) - 1} />)}</div>
          {listed.length === 0 && <Empty title="No file has that name" body="Try part of the path." />}
          {listed.length > more && <button class="more" onClick={() => grow(more + 12)}><Words kind="small" firm>{`Show more of ${listed.length}`}</Words></button>}
        </Panel>
      </div>
      <div class="side">
        <Panel title="How the code has grown" note="Lines of code at the end of each day.">
          <Probe count={days.length}>{(at) => <Lines at={at} height={170} unit="lines" labels={days.map((d) => day_name(d.day))} series={[{ name: 'Code', tone: 'plain', values: days.map((d) => d.code) }, { name: 'Tests', tone: 'dim', values: days.map((d) => d.tests) }]} />}</Probe>
        </Panel>
        <Panel title="Areas" note="Length is lines of code: orange has an open bug, green is checked, grey is not checked yet."><Bars rows={areas} /></Panel>
      </div>
      <div class="full">
        <Panel title="Hard files that change often" note="Every file, orange with an open bug and green with a fixed one. New bugs are most likely at the top right. Touch near a mark to name it.">
          <div class="probe" onPointerMove={pick} onPointerDown={pick}><Scatter dots={dots} chosen={close?.path ?? ''} height={320} /></div>
          {close && <Row last href={to_file(close.path)} title={base(close.path)} note={`${close.area}, ${many(close.month, 'edit')} this month, hardest function has ${many(close.hardest?.branches ?? 1, 'path')}`} end={<FileState file={close} />} />}
        </Panel>
      </div>
    </div>
    </>
  )
}
