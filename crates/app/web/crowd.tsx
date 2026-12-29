import type { RefObject } from 'preact'
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks'
import { severity_of } from './health'
import { Passenger } from './parts'
import type { Stop, Wait } from './queue'

type Spot = { left: number; right: number; floor: number; exit_x: number; exit_y: number }
type Rider = { wait: Wait; stop: number; seat: number; gone_ms: number }
export type Seats = (number | null)[]

export const [step_x, step_y] = [16, 13]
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

export const rows_of = (count: number, wide: number) => Math.ceil(Math.min(count, crowd_most) / across(wide))
const across = (wide: number) => Math.max(4, Math.floor(wide / step_x))
const from_middle = (k: number) => (k % 2 ? (k + 1) / 2 : -k / 2)

function place(spot: Spot, nr: number, centred: boolean): { x: number; y: number } {
  const wide = spot.right - spot.left
  const most = across(wide)
  const [row, column] = [Math.floor(nr / most), nr % most]
  const lean = row % 2 ? 3 : 0
  const x = centred ? spot.left + wide / 2 - (most % 2 ? body / 2 : step_x / 2 + body / 2) + from_middle(column) * step_x : spot.left + column * step_x
  return { x: x + lean, y: spot.floor - tall - row * step_y }
}

export function use_spots(own: RefObject<HTMLElement>): Spot[] {
  const [spots, keep] = useState<Spot[]>([])
  useLayoutEffect(() => {
    const read = () => {
      const next = [...own.current!.children].map((each) => {
        const stop = each as HTMLElement
        const [queue, platform] = [stop.querySelector<HTMLElement>('.queue')!, stop.querySelector<HTMLElement>('.platform')!]
        const left = stop.offsetLeft + queue.offsetLeft
        return { left, right: left + queue.offsetWidth, floor: stop.offsetTop + queue.offsetTop + queue.offsetHeight, exit_x: stop.offsetLeft + platform.offsetLeft + platform.offsetWidth / 2 - body / 2, exit_y: stop.offsetTop + platform.offsetTop + 16 }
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

export function Crowd({ stops, spots, at, centred }: { stops: Stop[]; spots: Spot[]; at: number; centred: boolean }) {
  const seats = useRef<Seats[]>([])
  const riders = useRef(new Map<number, Rider>())
  const [, again] = useState(0)
  const real_ms = performance.now()
  const here = new Set<number>()
  seats.current = stops.map(({ waiting }, stop) => {
    const next = seat(seats.current[stop] ?? [], waiting.map(({ row }) => row.id))
    const by_id = new Map(waiting.map((wait) => [wait.row.id, wait]))
    next.slice(0, crowd_most).forEach((id, nr) => {
      here.add(id!)
      riders.current.set(id!, { wait: by_id.get(id!)!, stop, seat: nr, gone_ms: 0 })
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
        const { x, y } = gone_ms ? { x: spot.exit_x, y: spot.exit_y } : place(spot, nr, centred)
        const push = Math.min(push_most, Math.max(0.6, stops[stop]!.waiting.length / push_from / 2))
        return <i key={id} data-gone={gone_ms ? '' : undefined} style={{ transform: `translate(${x.toFixed(1)}px, ${y.toFixed(1)}px)`, zIndex: gone_ms ? 99 : 90 - Math.floor(nr / across(spot.right - spot.left)), '--push': push.toFixed(2) }}><Passenger harm={severity_of(wait.row.harm)} tired={at - wait.from_ms > tired_ms} seed={id} /></i>
      })}
    </div>
  )
}
