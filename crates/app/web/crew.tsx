import type { ComponentChildren } from 'preact'
import { createContext } from 'preact'
import { useContext, useLayoutEffect, useRef } from 'preact/hooks'
import type { Facts } from './facts'
import { file_of, stage_of } from './facts'
import type { Spot } from './hop'
import { at, hop, is_calm } from './hop'
import { root_of, to_inside } from './links'
import type { Live } from './live'
import { use_live } from './live'
import { said_of } from './moves'
import { Agent, Words } from './parts'
import type { Run } from './store'
import { doing } from './story'

export type Worker = { id: number; file: string; does: string; said: string; href: string; flag?: string }
type Box = { x: number; y: number; w: number; h: number }
type Seat = { slot: number; worker: Worker }
type Stood = { file: string; spot: Spot; body: HTMLElement }

const crowd_most = 12
const crowd_narrow = 8
const nudges = [0, 0.5, -0.5, 1, -1]

export function workers_of({ going, learning, yard }: Facts): Worker[] {
  const href = (run: Run) => `${root_of(yard.project)}/run/${run.id}`
  return [
    ...going.map((run) => ({ id: run.id, file: run.file, does: stage_of(run), said: `${stage_of(run)}, ${file_of(run)}`, href: href(run) })),
    ...learning.map((run) => ({ id: run.id, file: '', does: 'read', said: doing(run), href: href(run) })),
  ]
}

const looks: Record<string, string> = { Reading: 'read', Searching: 'check', Testing: 'test', Writing: 'fix' }

function moved(workers: Worker[], lives: Map<number, Live>): Worker[] {
  return workers.map((worker) => {
    const live = lives.get(worker.id)
    const href = to_inside('run', worker.id)
    return live && worker.file ? { ...worker, href, file: live.place || worker.file, flag: live.now.verb, does: looks[live.now.verb]!, said: said_of(live.now) } : { ...worker, href }
  })
}

export const Working = createContext<Worker[] | null>(null)

export function Crowd() {
  const workers = useContext(Working)
  if (!workers) return null
  const shown = workers.slice(0, innerWidth < 700 ? crowd_narrow : crowd_most)
  return (
    <div class="crowd">
      {shown.length === 0 && <span class="one" title="Nothing is being worked on"><Agent mood="asleep" size={28} /></span>}
      {shown.map(({ id, does, said, href }) => <a key={id} class="one" href={href} title={said} aria-label={said}><Agent does={does} seed={id} size={28} /></a>)}
      {workers.length > shown.length && <Words kind="small" firm tone="work">{`+${workers.length - shown.length}`}</Words>}
    </div>
  )
}

function seated(old: Seat[], workers: Worker[]): Seat[] {
  const kept = old.flatMap(({ slot, worker }) => workers.filter((each) => each.id === worker.id).map((each) => ({ slot, worker: each })))
  const free = old.map(({ slot }) => slot).filter((slot) => !kept.some((each) => each.slot === slot))
  let next = Math.max(-1, ...old.map(({ slot }) => slot)) + 1
  const fresh = workers.filter((each) => !kept.some(({ worker }) => worker.id === each.id))
  return [...kept, ...fresh.map((worker) => ({ slot: free.shift() ?? next++, worker }))].sort((a, b) => a.slot - b.slot)
}

const shared = (a: Box, b: Box) => Math.max(0, Math.min(a.x + a.w, b.x + b.w) - Math.max(a.x, b.x)) * Math.max(0, Math.min(a.y + a.h, b.y + b.h) - Math.max(a.y, b.y))

function place(tile: Box, own: { w: number; h: number }, reach: number, taken: Box[], ground: { w: number; h: number }): Box {
  const middle = { x: tile.x + tile.w / 2 - own.w / 2, y: tile.y + tile.h / 2 - own.h / 2 }
  const tries = nudges.map((each) => each * reach)
  const spots = tries.flatMap((down) => tries.map((over) => ({
    x: Math.max(0, Math.min(ground.w - own.w, middle.x + over * own.w)), y: Math.max(0, Math.min(ground.h - own.h, middle.y + down * own.h)), w: own.w, h: own.h,
  })))
  const cost = (spot: Box) => taken.reduce((sum, each) => sum + shared(spot, each), 0) * 10 + Math.hypot(spot.x - middle.x, spot.y - middle.y)
  return spots.reduce((best, spot) => (cost(spot) < cost(best) ? spot : best))
}

const outline = ({ x, y, w, h }: Box) => `<rect class="here" x="${x.toFixed(1)}" y="${y.toFixed(1)}" width="${w.toFixed(1)}" height="${h.toFixed(1)}"/>`

function trace(layer: SVGGElement, from: Box, to: Box): void {
  if (is_calm()) return
  const spot = ({ x, y, w, h }: Box) => `${(x + w / 2).toFixed(1)} ${(y + h / 2).toFixed(1)}`
  const leg = document.createElementNS('http://www.w3.org/2000/svg', 'path')
  leg.setAttribute('class', 'leg')
  leg.setAttribute('pathLength', '1')
  leg.setAttribute('d', `M${spot(from)}L${spot(to)}`)
  leg.addEventListener('animationend', () => leg.remove())
  layer.append(leg)
}

function leave(layer: HTMLElement, body: HTMLElement, spot: Spot): void {
  const ghost = body.cloneNode(true) as HTMLElement
  ghost.removeAttribute('data-slot')
  ghost.hidden = false
  layer.append(ghost)
  const going = hop(ghost, spot, { x: spot.x, y: spot.y - 90 }, { high: 0, fade: 'out' })
  if (going) going.onfinish = () => ghost.remove()
  else ghost.remove()
}

export function Crew({ workers, small = false, children }: { workers: Worker[]; small?: boolean; children: ComponentChildren }) {
  const ground = useRef<HTMLDivElement>(null)
  const layer = useRef<HTMLDivElement>(null)
  const seats = useRef<Seat[]>([])
  const last = useRef(new Map<number, Stood>())
  const legs = useRef<SVGGElement>(null)
  const lines = useRef<SVGGElement>(null)
  const drawn = useRef('')
  seats.current = seated(seats.current, workers.filter((each) => each.file !== ''))
  const settle = () => {
    const home = ground.current!.getBoundingClientRect()
    const tiles = new Map([...ground.current!.querySelectorAll('[data-file]')].map((tile) => [tile.getAttribute('data-file')!, tile]))
    const zoom = home.width / Math.max(1, ground.current!.offsetWidth) || 1
    const within = (box: DOMRect): Box => ({ x: (box.x - home.x) / zoom, y: (box.y - home.y) / zoom, w: box.width / zoom, h: box.height / zoom })
    const taken = [...ground.current!.querySelectorAll('text[data-area]')].map((each) => within(each.getBoundingClientRect()))
    const outlines: string[] = []
    const middle = (file: string) => {
      const box = tiles.get(file)?.getBoundingClientRect()
      return box && within(box)
    }
    const now = new Map<number, Stood>()
    for (const body of layer.current!.querySelectorAll<HTMLElement>('[data-slot]')) {
      const slot = Number(body.dataset.slot)
      const { file, flag } = seats.current.find((each) => each.slot === slot)!.worker
      const box = tiles.get(file)?.getBoundingClientRect()
      body.hidden = !box
      if (!box) continue
      const spot = place(within(box), { w: body.offsetWidth, h: body.offsetHeight }, small ? 0.4 : 1, taken, { w: home.width / zoom, h: home.height / zoom })
      taken.push(spot)
      const before = last.current.get(slot)
      body.style.transform = at(spot)
      if (!before) hop(body, { x: spot.x, y: spot.y - 90 }, spot, { high: 0, wait: 60 * now.size, fade: 'in' })
      else if (before.file !== file) {
        hop(body, before.spot, spot, { high: 70 })
        const from = middle(before.file)
        if (from) trace(legs.current!, from, within(box))
      }
      now.set(slot, { file, spot, body })
      if (flag) outlines.push(outline(within(box)))
    }
    for (const { spot, body } of [...last.current].filter(([slot]) => !now.has(slot)).map(([, each]) => each)) leave(layer.current!, body, spot)
    last.current = now
    const next = outlines.join('')
    if (next !== drawn.current) lines.current!.innerHTML = next
    drawn.current = next
  }
  useLayoutEffect(settle)
  useLayoutEffect(() => {
    const watch = new ResizeObserver(() => requestAnimationFrame(() => (ground.current ? settle() : undefined)))
    watch.observe(ground.current!)
    return () => watch.disconnect()
  }, [])
  return (
    <div class="crewed" ref={ground}>
      {children}
      <svg class="trails" aria-hidden="true"><g ref={legs} /><g ref={lines} /></svg>
      <div class="crew" ref={layer}>
        {seats.current.map(({ slot, worker }) => {
          const inside = <><Agent size={small ? 16 : 26} does={worker.does} seed={slot} />{!small && <span key={`${worker.file} ${worker.flag}`} class="flag"><Words kind="small" firm tone="light">{worker.flag ?? worker.does}</Words></span>}</>
          return small ? <span key={slot} data-slot={slot} class="worker">{inside}</span> : <a key={slot} data-slot={slot} class="worker" href={worker.href} title={worker.said}>{inside}</a>
        })}
      </div>
    </div>
  )
}

export function Moving({ facts, workers, small, children }: { facts: Facts; workers: Worker[]; small?: boolean; children: ComponentChildren }) {
  return <Crew small={small ?? false} workers={moved(workers, use_live(facts))}>{children}</Crew>
}

export function Elsewhere({ facts }: { facts: Facts }) {
  const lives = use_live(facts)
  const out = facts.going.filter((run) => !facts.by_path.has(lives.get(run.id)?.place || run.file))
  if (!out.length) return null
  return (
    <div class="elsewhere">
      <Words kind="small" tone="quiet">Working on files the map leaves out</Words>
      {out.map((run) => {
        const live = lives.get(run.id)
        const said = live ? said_of(live.now) : `${stage_of(run)}, ${file_of(run)}`
        return <a key={run.id} class="one" href={to_inside('run', run.id)} title={said} aria-label={said}><Agent does={live ? looks[live.now.verb]! : stage_of(run)} seed={run.id} size={22} /></a>
      })}
    </div>
  )
}

export function Guide({ tab, low, busy }: { tab: string; low: boolean; busy: boolean }) {
  const body = useRef<HTMLSpanElement>(null)
  const last = useRef<{ tab: string; low: boolean; spot: Spot } | null>(null)
  const settle = () => {
    const own = body.current!
    const link = own.parentElement!.querySelector('[aria-current="page"]')
    if (!link) return
    const [box, home] = [link.getBoundingClientRect(), own.parentElement!.getBoundingClientRect()]
    const spot = { x: box.x - home.x + box.width / 2 - own.offsetWidth / 2, y: low ? -own.offsetHeight : box.bottom - home.y - own.offsetHeight - 3 }
    own.style.transform = at(spot)
    if (last.current && last.current.tab !== tab && last.current.low === low) hop(own, last.current.spot, spot, { high: low ? 44 : 26 })
    last.current = { tab, low, spot }
  }
  useLayoutEffect(settle, [tab, low])
  useLayoutEffect(() => {
    const watch = new ResizeObserver(() => requestAnimationFrame(() => (body.current ? settle() : undefined)))
    watch.observe(body.current!.parentElement!)
    return () => watch.disconnect()
  }, [tab, low])
  return <span class="guide" ref={body} aria-hidden="true"><Agent size={low ? 20 : 15} mood={busy ? 'awake' : 'asleep'} /></span>
}
