import { useState } from 'preact/hooks'
import type { Facts } from '../facts'
import { base, many } from '../facts'
import { to_inside } from '../links'
import { Empty, Field, Lines, Panel, Row, Scatter, Words } from '../parts'
import { Probe } from '../probe'
import { day_name, FileRow, FileState } from './shared'

export function Growth({ facts }: { facts: Facts }) {
  const [near, reach] = useState('')
  const days = facts.yard.code?.days ?? []
  const top_x = Math.sqrt(Math.max(1, ...facts.files.map((f) => f.month)))
  const top_y = Math.sqrt(Math.max(1, ...facts.files.map((f) => f.hardest?.branches ?? 0)))
  const dots = facts.files.map((f) => ({ id: f.path, x: Math.sqrt(f.month) / top_x, y: Math.sqrt(f.hardest?.branches ?? 0) / top_y, tone: f.open ? 'bug' : f.fixed ? 'good' : 'dim' }))
  const close = facts.by_path.get(near) ?? [...facts.files].sort((a, b) => b.risk - a.risk)[0]
  const pick = (e: PointerEvent) => {
    const field = (e.currentTarget as HTMLElement).querySelector('[layer-name="Field"]')!.getBoundingClientRect()
    const [x, y] = [(e.clientX - field.left) / field.width, 1 - (e.clientY - field.top) / field.height]
    const best = dots.reduce((a, d) => {
      const far = ((d.x - x) * field.width) ** 2 + ((d.y - y) * field.height) ** 2
      return far < a.far ? { id: d.id, far } : a
    }, { id: '', far: Infinity })
    if (best.id) reach(best.id)
  }
  return (
    <>
      <Panel bare title="Lines of code" note="At the end of each day.">
        <Probe count={days.length}>{(at) => <Lines at={at} height={150} unit="lines" labels={days.map((d) => day_name(d.day))} series={[{ name: 'Code', tone: 'plain', values: days.map((d) => d.code) }, { name: 'Tests', tone: 'dim', values: days.map((d) => d.tests) }]} />}</Probe>
      </Panel>
      <Panel bare title="Hard files that change often" note="Every file, orange with an open bug and green with a fixed one. New bugs are most likely at the top right. Touch near a mark to name it.">
        <div class="probe" onPointerMove={pick} onPointerDown={pick}><Scatter dots={dots} chosen={close?.path ?? ''} height={260} /></div>
        {close && <Row last href={to_inside('file', close.path)} title={base(close.path)} note={`${close.area}, ${many(close.month, 'edit')} this month, hardest function has ${many(close.hardest?.branches ?? 1, 'path')}`} end={<FileState file={close} />} />}
      </Panel>
    </>
  )
}

export function Every({ facts }: { facts: Facts }) {
  const [find, seek] = useState('')
  const [more, grow] = useState(12)
  const wanted = find.trim().toLowerCase()
  const listed = facts.files.filter((f) => f.path.toLowerCase().includes(wanted)).sort((a, b) => b.risk - a.risk || b.lines - a.lines)
  return (
    <>
      <div onInput={(e) => (seek((e.target as HTMLInputElement).value), grow(12))}><Field hint={`Find one of ${many(facts.files.length, 'file')}`} /></div>
      <div class="list">{listed.slice(0, more).map((f, k) => <FileRow key={f.path} file={f} last={k === Math.min(more, listed.length) - 1} />)}</div>
      {listed.length === 0 && <Empty title="No file has that name" body="Try part of the path." />}
      {listed.length > more && <button class="more" onClick={() => grow(more + 12)}><Words kind="small" firm>{`Show more of ${listed.length}`}</Words></button>}
    </>
  )
}
