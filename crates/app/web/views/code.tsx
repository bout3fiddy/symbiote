import { useState } from 'preact/hooks'
import type { Spot } from '../chart'
import { sky_of_areas, sky_of_files } from '../chart'
import type { Facts } from '../facts'
import { base, many } from '../facts'
import { to_area, to_file } from '../links'
import { Bars, Choice, Empty, Field, Lines, Panel, Row, Scatter, Words } from '../parts'
import { Probe } from '../probe'
import { SkyOf } from '../sky'
import { day_name, FileRow, FileState } from './shared'

function said_of(words: string[]): string {
  return words.length > 1 ? `${words.slice(0, -1).join(', ')} and ${words.at(-1)}` : words[0] ?? ''
}

function MapOf({ facts, area }: { facts: Facts; area: string }) {
  const [chosen, choose] = useState('')
  const make = (wide: number) => {
    const tall = wide < 600 ? (area ? 440 : 460) : area ? 560 : 460
    return area ? sky_of_files(facts, area, wide, tall) : sky_of_areas(facts, wide, tall)
  }
  const file = facts.by_path.get(chosen)
  const station = facts.stations.find((a) => a.name === area)
  const traced = facts.yard.map?.noted ?? 0
  const pick = (node: Spot | undefined) => {
    if (node?.kind === 'area') location.hash = node.href
    else choose(!node || node.id === chosen ? '' : node.id)
  }
  const note = area
    ? `Marks are files, sized by lines of code. Lines join files that work together, brighter where Symbiote traced the link itself.${station?.words.length ? ` Mostly about ${said_of(station.words)}.` : ''}`
    : `Lines join areas that import each other or change together, brighter where Symbiote traced the link itself. An area fills up as it is checked. ${traced} of ${many(facts.files.length, 'file')} have notes.`
  return (
    <Panel title={area ? `How ${area} fits together` : 'How the code fits together'} note={note}>
      <SkyOf make={make} on={[facts.yard.map, area]} chosen={chosen} choose={pick} />
      {file && <Row last href={to_file(file.path)} title={base(file.path)} note={`${many(file.lines, 'line')}, works with ${many(facts.near.get(file.path)?.length ?? 0, 'file')}`} end={<FileState file={file} />} />}
    </Panel>
  )
}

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
      parts: [{ share: lines((s) => s === 'open') / most, tone: 'breach' }, { share: lines((s) => s !== 'open' && s !== 'bare') / most, tone: 'hull' }, { share: lines((s) => s === 'bare') / most, tone: 'hull-dim' }],
    }
  }).sort((a, b) => b.all - a.all)
  const top_x = Math.sqrt(Math.max(1, ...inside.map((f) => f.month)))
  const top_y = Math.sqrt(Math.max(1, ...inside.map((f) => f.hardest?.branches ?? 0)))
  const dots = inside.map((f) => ({ id: f.path, x: Math.sqrt(f.month) / top_x, y: Math.sqrt(f.hardest?.branches ?? 0) / top_y, tone: f.open ? 'breach' : f.fixed ? 'sealed' : 'hull-dim' }))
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
  return (
    <div class="grid">
      <div class="full">
        <Choice options={['All', ...areas.map((a) => a.name)]} value={area || 'All'} hrefs={['#/code', ...areas.map((a) => to_area('code', a.name))]} />
      </div>
      <div class="full"><MapOf facts={facts} area={area} /></div>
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
          <Probe count={days.length}>{(at) => <Lines at={at} height={170} unit="lines" labels={days.map((d) => day_name(d.day))} series={[{ name: 'Code', tone: 'hull', values: days.map((d) => d.code) }, { name: 'Tests', tone: 'hull-dim', values: days.map((d) => d.tests) }]} />}</Probe>
        </Panel>
        <Panel title="Areas" note="Length is lines of code: amber has an open bug, pale is checked, dim is not checked yet."><Bars rows={areas} /></Panel>
      </div>
      <div class="full">
        <Panel title="Hard files that change often" note="Every file, amber with an open bug and blue with a fixed one. New bugs are most likely at the top right. Touch near a mark to name it.">
          <div class="probe" onPointerMove={pick} onPointerDown={pick}><Scatter dots={dots} chosen={close?.path ?? ''} height={320} /></div>
          {close && <Row last href={to_file(close.path)} title={base(close.path)} note={`${close.area}, ${many(close.month, 'edit')} this month, hardest function has ${many(close.hardest?.branches ?? 1, 'path')}`} end={<FileState file={close} />} />}
        </Panel>
      </div>
    </div>
  )
}
