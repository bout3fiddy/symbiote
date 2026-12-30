import type { ComponentChildren } from 'preact'
import { useLayoutEffect, useRef, useState } from 'preact/hooks'
import { changed_in, use_changes } from '../changes'
import type { Spot } from '../crowd'
import type { Facts } from '../facts'
import { ago, base, many, span, step_names } from '../facts'
import { severity_of } from '../health'
import { to_inside } from '../links'
import { use_live } from '../live'
import { Passenger, Row, State, Words } from '../parts'
import type { Stop } from '../queue'
import type { BugRow, Run } from '../store'
import { Card } from './edits'

type Limb = { d: string; ends: { x: number; y: number }[] }
type Rect = { left: number; right: number; top: number; bottom: number; middle: number }

const cards_most = 6
const waiting_most = 6
const bugs_most = 8
const reach = 153
const bus = 28
const [thick, knot] = [6, 16]

export function bugs_of(facts: Facts, run: Run): BugRow[] {
  const by_id = new Map(facts.yard.rows.map((row) => [row.id, row]))
  return [run.id, ...(run.with ?? [])].flatMap((id) => by_id.get(facts.yard.runs.get(id)?.row ?? 0) ?? [])
}

function limb_of(rects: Rect[], x: number): Limb {
  const top = Math.min(...rects.map((each) => each.top))
  const first = rects.filter((each) => each.top < top + 8)
  const ends = first.length === 1 ? [{ x: Math.max(first[0]!.left + knot, Math.min(first[0]!.right - knot, x)), y: top }] : first.map(({ middle }) => ({ x: middle, y: top }))
  const xs = [x, ...ends.map((each) => each.x)]
  const [left, right] = [Math.min(...xs), Math.max(...xs)]
  const under = rects.filter((each) => each.top >= top + 8).flatMap((each) => {
    const above = rects.filter((other) => other.bottom <= each.top && other.left < each.middle && other.right > each.middle).sort((a, b) => b.bottom - a.bottom)[0]
    return above ? [{ x: each.middle, y: each.top, from: above.bottom }] : []
  })
  const half = thick / 2
  const cross = right > left ? `M${left - half} ${bus}H${right + half}` : ''
  return { d: `M${x} ${-reach}V${bus}${cross}${ends.map((each) => `M${each.x} ${bus}V${each.y}`).join('')}${under.map((each) => `M${each.x} ${each.from}V${each.y}`).join('')}`, ends: [...ends, ...under] }
}

function use_limb(x: number, name: string): { own: preact.RefObject<HTMLDivElement>; limb: Limb | null } {
  const own = useRef<HTMLDivElement>(null)
  const [limb, grow] = useState<Limb | null>(null)
  useLayoutEffect(() => {
    const read = () => {
      const home = own.current!.getBoundingClientRect()
      const rects = [...own.current!.querySelectorAll<Element>(own.current!.querySelector('.map rect[data-area]') ? '.map rect[data-area]' : '[data-twig]')].map((each) => {
        const box = each.getBoundingClientRect()
        const [left, right, top, bottom] = [box.left - home.left, box.right - home.left, box.top - home.top, box.bottom - home.top].map(Math.round) as [number, number, number, number]
        return { left, right, top, bottom, middle: Math.round((left + right) / 2) }
      })
      const top = Math.min(...rects.map((each) => each.top))
      const next = rects.length ? limb_of(own.current!.querySelector('.map') ? rects.filter((each) => each.top < top + 8) : rects, x) : null
      grow((old) => (JSON.stringify(old) === JSON.stringify(next) ? old : next))
    }
    const watch = new ResizeObserver(read)
    watch.observe(own.current!)
    const change = new MutationObserver(read)
    change.observe(own.current!.querySelector('.twigs')!, { childList: true, subtree: false })
    read()
    return () => {
      watch.disconnect()
      change.disconnect()
    }
  }, [x, name])
  return { own, limb }
}

function Waiting({ stop, now }: { stop: Stop; now: number }) {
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

function Cards({ facts, runs, step, is_past }: { facts: Facts; runs: Run[]; step: string; is_past: boolean }) {
  const lives = use_live(facts)
  const shown = runs.slice(0, cards_most)
  const texts = use_changes(shown.filter((run) => facts.going.includes(run)).map((run) => run.id))
  return (
    <>
      {shown.map((run) => {
        const text = texts.get(run.id) ?? ''
        const bugs = bugs_of(facts, run)
        const lead = bugs.length > 0 && <span class="frame" style={{ gridTemplateColumns: `repeat(${Math.min(bugs.length, bugs_most)}, 14px)` }} title={many(bugs.length, 'bug')}>{bugs.slice(0, bugs_most).map((row) => <Passenger key={row.id} size={14} harm={severity_of(row.harm)} seed={row.id} />)}</span>
        return <div key={run.id} class="twig" data-twig=""><Card facts={facts} run={run} live={is_past ? undefined : lives.get(run.id)} all={changed_in(text)} diff={text} lead={lead} step={step} /></div>
      })}
    </>
  )
}

export function Branch({ facts, stop, spot, now, is_past, children }: { facts: Facts; stop: Stop; spot: Spot; now: number; is_past: boolean; children?: ComponentChildren }) {
  const { action, working } = stop
  const { own, limb } = use_limb(Math.round((spot.left + spot.right) / 2), action)
  const more = working.length - cards_most
  const held = useRef({ action, wide: 0, high: 0 })
  useLayoutEffect(() => {
    const { offsetWidth: wide, offsetHeight: high } = own.current!
    const is_same = held.current.action === action && held.current.wide === wide
    held.current = { action, wide, high: is_past && is_same ? Math.max(held.current.high, high) : high }
  })
  return (
    <div class="branch" ref={own} style={is_past && held.current.action === action ? { minHeight: held.current.high } : undefined}>
      {limb && <svg key={action} class="limb" aria-hidden="true"><path d={limb.d} pathLength={1} />{limb.ends.map(({ x, y }) => <rect key={`${x} ${y}`} x={x - knot / 2} y={y - knot / 2} width={knot} height={knot} />)}</svg>}
      <div key={action} class="twigs" data-one={children || !working.length ? '' : undefined}>{children ?? (working.length ? <Cards facts={facts} runs={working} step={step_names[action]!} is_past={is_past} /> : <Waiting stop={stop} now={now} />)}</div>
      {!children && more > 0 && <Words kind="small" firm tone="work">{`+${more}`}</Words>}
    </div>
  )
}
