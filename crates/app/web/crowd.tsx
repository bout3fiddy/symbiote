import type { RefObject } from 'preact'
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks'
import { severity_of } from './health'
import { Passenger } from './parts'
import type { Stop, Wait } from './queue'
import { box_most } from './queue'

export type Held = { stop: number; seats: Seats; pitch: number }
type Spot = { left: number; right: number; floor: number; exit_x: number; exit_y: number }
type Rider = { wait: Wait; stop: number; seat: number; gone_ms: number }
export type Seats = (number | null)[]

const [step_x, step_y] = [16, 13]
const crowd_most = 60
const [body, tall] = [14, 17]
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
const [deep_wide, deep_narrow] = [4, 2]
const rows_of = (count: number, wide: number, grow: number) => Math.max(1, Math.ceil(Math.min(count, crowd_most) / across(wide, grow)))
const rise = (rows: number, grow: number, centred: boolean) => step_y * grow * Math.min(1, (centred ? deep_wide : deep_narrow) / rows)
export const depth_of = (count: number, wide: number, grow: number, centred: boolean) => Math.round(rise(rows_of(count, wide, grow), grow, centred) * rows_of(count, wide, grow))
const across = (wide: number, grow: number) => Math.max(4, Math.floor(wide / (step_x * grow)))
const from_middle = (k: number) => (k % 2 ? (k + 1) / 2 : -k / 2)

const [slot_x, slot_edge] = [62 / box_most, 2]

function place(spot: Spot, nr: number, centred: boolean, pitch: number, grow: number, count: number): { x: number; y: number } {
  const [wide_one, tall_one, by_x] = [body * grow, tall * grow, step_x * grow]
  if (pitch) return { x: spot.left + slot_edge + (slot_x - wide_one) / 2 + (nr % box_most) * slot_x, y: spot.floor + Math.floor(nr / box_most) * pitch - tall_one }
  const wide = spot.right - spot.left
  const most = across(wide, grow)
  const by_y = rise(rows_of(count, wide, grow), grow, centred)
  const [row, column] = [Math.floor(nr / most), nr % most]
  const x = centred ? spot.left + wide / 2 - (most % 2 ? wide_one / 2 : by_x / 2 + wide_one / 2) + from_middle(column) * by_x : spot.left + column * by_x
  return { x, y: spot.floor - tall_one - row * by_y }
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
        return { left, right: left + Math.round(queue.width), floor: Math.round(queue.bottom - home.top), exit_x: Math.round(exit.left - home.left + exit.width / 2 - body / 2), exit_y }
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
    next.slice(0, crowd_most).forEach((id, nr) => {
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
        const { x, y } = gone_ms ? { x: spot.exit_x, y: spot.exit_y } : place(spot, nr, centred, stop === held.stop ? held.pitch : 0, grow, stops[stop]!.waiting.length)
        const push = Math.min(push_most, Math.max(0.6, stops[stop]!.waiting.length / push_from / 2))
        return <i key={id} data-gone={gone_ms ? '' : undefined} style={{ transform: `translate(${x.toFixed(1)}px, ${y.toFixed(1)}px)`, zIndex: gone_ms ? 99 : 90 - Math.floor(nr / across(spot.right - spot.left, grow)), '--push': push.toFixed(2) }}><Passenger size={Math.round(body * grow)} harm={severity_of(wait.row.harm)} tired={at - wait.from_ms > tired_ms} seed={id} /></i>
      })}
    </div>
  )
}
