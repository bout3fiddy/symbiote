import type { RefObject } from 'preact'
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks'
import { severity_of } from './health'
import { Passenger } from './parts'
import type { Stop, Wait } from './queue'
import { box_most } from './queue'

export type Held = { stop: number; seats: Seats }
export type Spot = { left: number; right: number; top: number; floor: number; exit_x: number; exit_y: number }
type Rider = { wait: Wait; stop: number; seat: number; gone_ms: number }
export type Seats = (number | null)[]

const step = 16
const stack_step = 24
const body = 14
const fade_ms = 900
const tired_ms = 6 * 3_600_000
const [push_from, push_most] = [6, 2.4]

export function seat(old: Seats, ids: number[]): Seats {
  const here = new Set(ids)
  const kept: Seats = old.map((id) => (id !== null && here.has(id) ? id : null))
  const known = new Set(kept)
  for (const id of ids) {
    if (known.has(id)) continue
    const free = kept.indexOf(null)
    kept[free < 0 ? kept.length : free] = id
  }
  while (kept.length > 0) {
    const last = kept.pop()!
    if (last === null) continue
    const free = kept.indexOf(null)
    kept[free < 0 ? kept.length : free] = last
    if (free < 0) break
  }
  return kept
}

export const [plain, large] = [1, 1.3]
const [deep_wide, deep_narrow] = [6, 3]
const roomy = 4
const rows_of = (count: number, wide: number, grow: number, centred: boolean) => Math.min(centred ? deep_wide : deep_narrow, Math.max(1, Math.ceil(count / across(wide, grow))))
export const depth_of = (count: number, wide: number, grow: number, centred: boolean) => Math.round(step * grow * rows_of(count, wide, grow, centred))
export const is_roomy = (count: number, wide: number) => Math.ceil(count / across(wide, large)) <= roomy
const across = (wide: number, grow: number) => Math.max(4, Math.floor(wide / (step * grow)))
const from_middle = (k: number) => (k % 2 ? (k + 1) / 2 : -k / 2)

export const stacks_in = (wide: number, grow: number) => Math.max(4, Math.floor(wide / (stack_step * grow)))
export const stack_depth = (grow: number) => Math.round(box_most * step * grow)

function place(spot: Spot, nr: number, centred: boolean, is_stacked: boolean, grow: number): { x: number; y: number } {
  const [one, by_x] = [body * grow, (is_stacked ? stack_step : step) * grow]
  const wide = spot.right - spot.left
  const most = is_stacked ? stacks_in(wide, grow) : across(wide, grow)
  const by_y = step * grow
  const [row, column] = is_stacked ? [nr % box_most, Math.floor(nr / box_most)] : [Math.floor(nr / most), nr % most]
  const x = centred ? spot.left + wide / 2 - (most % 2 ? one / 2 : by_x / 2 + one / 2) + from_middle(column) * by_x : spot.left + column * by_x
  return { x, y: centred || is_stacked ? spot.floor - one - row * by_y : spot.top + row * by_y }
}

export function use_spots(own: RefObject<HTMLElement>): Spot[] {
  const [spots, keep] = useState<Spot[]>([])
  useLayoutEffect(() => {
    const read = () => {
      const home = own.current!.getBoundingClientRect()
      const next = [...own.current!.querySelectorAll<HTMLElement>('.queue')].map((each) => {
        const queue = each.getBoundingClientRect()
        const exit = (each.parentElement!.querySelector('.platform') ?? each).getBoundingClientRect()
        const [left, exit_y] = [queue.left - home.left, exit.top - home.top + 16].map(Math.round) as [number, number]
        return { left, right: left + Math.round(queue.width), top: Math.round(queue.top - home.top), floor: Math.round(queue.bottom - home.top), exit_x: Math.round(exit.left - home.left + exit.width / 2 - body / 2), exit_y }
      })
      keep((old) => (JSON.stringify(old) === JSON.stringify(next) ? old : next))
    }
    const watch = new ResizeObserver(read)
    watch.observe(own.current!)
    read()
    return () => watch.disconnect()
  }, [])
  return spots
}

export function Crowd({ stops, spots, at, centred, held, grow }: { stops: Stop[]; spots: Spot[]; at: number; centred: boolean; held: Held; grow: number }) {
  const seats = useRef<Seats[]>([])
  const riders = useRef(new Map<number, Rider>())
  const [, again] = useState(0)
  const real_ms = performance.now()
  const here = new Set<number>()
  seats.current = stops.map(({ waiting }, stop) => {
    const next = stop === held.stop ? held.seats : seat(seats.current[stop] ?? [], waiting.map(({ row }) => row.id))
    const by_id = new Map(waiting.map((wait) => [wait.row.id, wait]))
    const spot = spots[stop]
    const room = stop === held.stop || !spot ? next.length : across(spot.right - spot.left, grow) * (centred ? deep_wide : deep_narrow)
    next.slice(0, room).forEach((id, nr) => {
      if (id === null) return
      here.add(id)
      riders.current.set(id, { wait: by_id.get(id)!, stop, seat: nr, gone_ms: 0 })
    })
    return next
  })
  for (const [id, rider] of riders.current) {
    if (here.has(id)) continue
    if (!rider.gone_ms) riders.current.set(id, { ...rider, gone_ms: real_ms })
    else if (real_ms - rider.gone_ms > fade_ms) riders.current.delete(id)
  }
  const is_leaving = riders.current.size > here.size
  useEffect(() => {
    if (!is_leaving) return
    const timer = setTimeout(() => again((n) => n + 1), fade_ms + 50)
    return () => clearTimeout(timer)
  })
  if (spots.length < stops.length) return null
  return (
    <div class="crowded" aria-hidden="true">
      {[...riders.current].sort(([a], [b]) => a - b).map(([id, { wait, stop, seat: nr, gone_ms }]) => {
        const spot = spots[stop]!
        const { x, y } = gone_ms ? { x: spot.exit_x, y: spot.exit_y } : place(spot, nr, centred, stop === held.stop, grow)
        const push = Math.min(push_most, Math.max(0.6, stops[stop]!.waiting.length / push_from / 2))
        return <i key={id} data-gone={gone_ms ? '' : undefined} style={{ transform: `translate(${x.toFixed(1)}px, ${y.toFixed(1)}px)`, zIndex: gone_ms ? 99 : 90 - Math.floor(nr / across(spot.right - spot.left, grow)), '--push': push.toFixed(2) }}><Passenger size={Math.round(body * grow)} harm={severity_of(wait.row.harm)} tired={at - wait.from_ms > tired_ms} seed={id} /></i>
      })}
    </div>
  )
}
