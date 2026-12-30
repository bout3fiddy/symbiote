import { useEffect, useState } from 'preact/hooks'
import type { Facts } from './facts'
import { action_of } from './facts'
import { api } from './links'
import type { Hop, Move, Trail } from './moves'
import { hops_of, place_of } from './moves'
import { ask } from './store'

export type Live = { now: Hop; place: string; past: { hop: Hop; move: Move }[]; total: number; is_busy: boolean }
type Kept = { kind: string; who: string; seen: number; queue: { hop: Hop; move: Move }[]; live: Live | null }

const poll_ms = 3000
const quiet_ms = 30_000
const beat_ms = 320
const turns = 3
const past_most = 60
const queue_most = 8
const kinds = ['hunt', 'repair', 'review']
const silent = ['prove', 'judge', 'verify', 'publish', 'baseline']
const kept = new Map<string, Map<number, Kept>>()
const writing = new Map<string, Map<number, string>>()
const ears = new Set<() => void>()
let facts: Facts | null = null
let polling: ReturnType<typeof setTimeout> | undefined
let beating: ReturnType<typeof setInterval> | undefined
let beat = 0

const kind_of = (who: string) => kinds.find((kind) => who.startsWith(kind)) ?? ''

function fits(run: number, kind: string): boolean {
  const found = facts?.yard.runs.get(run)
  const action = found ? action_of(found) : ''
  return !kind || action === kind || !(kinds.includes(action) || silent.includes(action))
}

const own = () => {
  const name = facts?.yard.project ?? ''
  if (!kept.has(name)) kept.set(name, new Map())
  return kept.get(name)!
}

function step(old: Live | null, { hop, move }: { hop: Hop; move: Move }, total: number): Live {
  const place = place_of(hop.path, facts!.by_path) || old?.place || ''
  return { now: hop, place, past: [{ hop, move }, ...(old?.past ?? [])].slice(0, past_most), total, is_busy: !move.is_done }
}

function hear(trails: Trail[]): void {
  const all = own()
  writing.set(facts!.yard.project, new Map(trails.flatMap(({ run, writes }) => (writes ? [[run, writes] as const] : []))))
  for (const id of all.keys()) if (!trails.some(({ run }) => run === id)) all.delete(id)
  for (const { run, who, total, moves } of trails) {
    const kind = kind_of(who)
    const old = all.get(run)
    const is_same = old !== undefined && old.who === who && total >= old.seen
    const each: Kept = is_same ? old : { kind, who, seen: 0, queue: [], live: old?.kind === kind ? old.live : null }
    const fresh = moves.filter((move) => move.nr >= each.seen).flatMap((move) => hops_of(move).map((hop) => ({ hop, move })))
    each.seen = Math.max(total, each.seen)
    if (is_same) each.queue = [...each.queue, ...fresh].slice(-queue_most)
    else for (const one of fresh) each.live = step(each.live, one, total)
    const last = moves.at(-1)
    if (each.live && !each.queue.length && last) each.live = { ...each.live, is_busy: !last.is_done, total }
    all.set(run, each)
  }
}

function play(): void {
  beat += 1
  let moved = false
  for (const [run, each] of own()) {
    if ((run + beat) % turns || !each.queue.length) continue
    each.live = step(each.live, each.queue.shift()!, each.seen)
    moved = true
  }
  if (moved) ears.forEach((ear) => ear())
}

async function poll(): Promise<void> {
  clearTimeout(polling)
  if (!ears.size) return
  let wait = poll_ms
  if (facts && document.visibilityState === 'visible' && facts.yard.active.length) {
    const name = facts.yard.project
    try {
      const trails = await ask<Trail[]>(api('moves', ''))
      if (facts.yard.project === name) hear(trails)
      ears.forEach((ear) => ear())
    } catch {
      wait = quiet_ms
    }
  }
  clearTimeout(polling)
  if (ears.size) polling = setTimeout(() => void poll(), wait)
}

function use_ear(of: Facts): void {
  const [, turn] = useState(0)
  facts = of
  useEffect(() => {
    const ear = () => turn((n) => n + 1)
    ears.add(ear)
    if (ears.size === 1) {
      void poll()
      beating = setInterval(play, beat_ms)
    }
    return () => {
      ears.delete(ear)
      if (!ears.size) clearInterval(beating)
    }
  }, [])
}

export function use_live(of: Facts): Map<number, Live> {
  use_ear(of)
  return new Map([...own()].flatMap(([run, { kind, live }]) => (live && fits(run, kind) ? [[run, live] as const] : [])))
}

export function use_writing(of: Facts): Map<number, string> {
  use_ear(of)
  return writing.get(of.yard.project) ?? new Map()
}
