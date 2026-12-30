import type { ComponentChildren } from 'preact'
import { useLayoutEffect, useRef, useState } from 'preact/hooks'
import type { Spot } from '../crowd'
import { ago, base, span, step_names } from '../facts'
import { severity_of } from '../health'
import { to_inside } from '../links'
import { Passenger, Row, State, Words } from '../parts'
import type { Stop } from '../queue'

type Limb = { d: string; ends: { x: number; y: number }[] }
type Rect = { left: number; right: number; top: number; middle: number }

const waiting_most = 6
const [reach, reach_short] = [153, 16]
const bus = 28
const [half, knot] = [3, 16]
const near = 8

function limb_of(rects: Rect[], from: number[], up: number): Limb {
  const top = Math.min(...rects.map((each) => each.top))
  const first = rects.filter((each) => each.top < top + near)
  const own = first[0]!
  const ends = first.length === 1 && from.length === 1 ? [{ x: Math.max(own.left + knot, Math.min(own.right - knot, from[0]!)), y: top }] : first.map(({ middle }) => ({ x: middle, y: top }))
  const xs = [...from, ...ends.map((each) => each.x)]
  const [left, right] = [Math.min(...xs), Math.max(...xs)]
  const cross = right > left ? `M${left - half} ${bus}H${right + half}` : ''
  return { d: `${from.map((x) => `M${x} ${-up}V${bus}`).join('')}${cross}${ends.map((each) => `M${each.x} ${bus}V${each.y}`).join('')}`, ends }
}

export function Waiting({ stop, now }: { stop: Stop; now: number }) {
  const { action, waiting } = stop
  const more = waiting.length - waiting_most
  return (
    <section class="twig-list" data-twig="">
      <Words firm>{waiting.length ? 'Waiting' : `Nothing in ${step_names[action]}`}</Words>
      <div>{waiting.slice(0, waiting_most).map(({ row, title, file, from_ms }, k, all) => <Row key={row.id} href={row.run ? to_inside('run', row.run) : file ? to_inside('file', file) : ''} lead={<Passenger size={18} harm={severity_of(row.harm)} seed={row.id} />} title={title || base(file) || 'A bug that is settled now'} note={`${base(file)}, found ${ago(row.found_ms, now)}`} end={row.harm ? <span class="waited"><State kind={severity_of(row.harm)} /><Words kind="small" tone="quiet">{span(now - from_ms)}</Words></span> : <span />} last={k === all.length - 1} />)}</div>
      {more > 0 && <Words kind="small" firm tone="quiet">{`+${more}`}</Words>}
    </section>
  )
}

export function Branch({ name, spots, whole, is_past, children }: { name: string; spots: Spot[]; whole: boolean; is_past: boolean; children: ComponentChildren }) {
  const own = useRef<HTMLDivElement>(null)
  const held = useRef({ name, wide: 0, high: 0 })
  const [limb, grow] = useState<Limb | null>(null)
  const from = spots.map(({ left, right }) => Math.round((left + right) / 2))
  const read = () => {
    const home = own.current!.getBoundingClientRect()
    const twigs = own.current!.querySelectorAll('[data-twig]')
    const all = twigs.length ? twigs : own.current!.querySelectorAll('.map rect[data-area]')
    const rects = [...all].map((each) => {
      const box = each.getBoundingClientRect()
      const [left, right, top] = [box.left - home.left, box.right - home.left, box.top - home.top].map(Math.round) as [number, number, number]
      return { left, right, top, middle: Math.round((left + right) / 2) }
    })
    const next = rects.length && from.length ? limb_of(rects, from, whole ? reach : reach_short) : null
    grow((old) => (JSON.stringify(old) === JSON.stringify(next) ? old : next))
  }
  const latest = useRef(read)
  latest.current = read
  useLayoutEffect(() => {
    read()
    const { offsetWidth: wide, offsetHeight: high } = own.current!
    const is_same = held.current.name === name && held.current.wide === wide
    held.current = { name, wide, high: is_past && is_same ? Math.max(held.current.high, high) : high }
  })
  useLayoutEffect(() => {
    const watch = new ResizeObserver(() => latest.current())
    watch.observe(own.current!)
    return () => watch.disconnect()
  }, [])
  return (
    <div class="branch" ref={own} style={is_past && held.current.name === name ? { minHeight: held.current.high } : undefined}>
      {limb && <svg key={name} class="limb" aria-hidden="true"><path d={limb.d} pathLength={1} />{limb.ends.map(({ x, y }) => <rect key={`${x} ${y}`} x={x - knot / 2} y={y - knot / 2} width={knot} height={knot} />)}</svg>}
      <div class="twigs">{children}</div>
    </div>
  )
}
