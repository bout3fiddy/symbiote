import { useEffect, useLayoutEffect, useState } from 'preact/hooks'

export type Step = { action: string; started_ms: number; ms: number | null; result: string; reason: string | null; model: string | null; usd: number; tokens: number; parts?: { model: string; usd: number; ms: number; said: string | null }[] }
export type End = {
  kind: 'clean' | 'alarm' | 'aside' | 'failed' | 'ready' | 'fixed' | 'declined' | 'paused' | 'lost'; said: string
  bug: ['open' | 'ready' | 'fixed' | 'quiet', string] | null
}
export type Run = {
  id: number; row: number | null; about?: number | null; file: string; home: string; lens: string; started_ms: number; finished_ms: number | null
  end: End; merged: boolean; with?: number[]; pile?: { tie: string; key?: string | number | null }; title: string | null; severity: string | null; story: string | null; test: string | null; steps: Step[]; earlier: Step[]; hunt_usd: number; noted: boolean
}
export type Fn = { name: string; line: number; lines: number; branches: number }
export type File = {
  path: string; lines: number; branches: number; hardest: Fn | null
  month: number; edits: number; fixes: number; edited: number[]
}
export type Day = { day: string; code: number; tests: number; commits: number }
export type Code = { head: string; files: File[]; days: Day[] }
export type Atlas = { areas: { name: string; words: string[] }[]; of: number[]; links: [number, number, number, number, number][]; noted: number }
export type Taken = { run: number | null; state: 'waiting' | 'taken' | 'done'; outcome: string | null }
export type Look = Taken & { id: number; files: number; read: number | null }
export type Invariant = {
  id: number; behaviour: number | null; book?: number | null; words: string; harm: string; formula: { file: string; name: string } | null; spans: { source: string; words: string }[]; added_by: string; added_ms: number; outcome: string | null; wrong: string | null; is_dropped: boolean; security?: boolean
  files: { path: string; why: string }[]; files_total: number; files_seen: number; files_begun: number; files_left: number; looks: Look[]; looks_total: number; bugs: (Taken & { id: number; look: number; words: string; is_settled: boolean; is_other: boolean; misread: string | null })[]; bugs_total: number
}
export type Behaviour = { id: number; kind: 'project' | 'behaviour'; words: string; source: string; quote: string | null; invariants: number }
export type RuleBook = { id: number; name?: string | null; words: string; harm: string; action?: string | null; rules: number; looks?: number; places_open?: number }
export type Line = { books?: RuleBook[]; unfiled?: number; behaviours: Behaviour[]; behaviours_total: number; invariants: Invariant[]; invariants_total: number }
export type Budget = Record<string, Record<string, unknown> | boolean | number>
export type Yard = {
  boot: number; version: number; project: string; branch: string; reading: boolean; unread: string[]; running: boolean; paused: boolean; hunts: number | null
  active: number[]; places?: number; lean?: boolean; piles?: { kept_for_finding: number; names?: Record<string, string>; piles: { tie: string; rule: number | null; leaves_ms?: number | null; bugs: number[] }[] } | null; budget: Budget | null; runs: Map<number, Run>; code: Code | null; map: Atlas | null; invariants: number
  check: { head: string; failing: number } | null; disputes: Invariant[]; rows: BugRow[]; automatic: boolean; got_ms: number; turn: number
}
export type BugRow = { id: number; after?: number; of?: number; outcome?: string; is_over: boolean; found_ms: number; settled_ms?: number; rests_until_ms?: number; rule?: number; harm?: string; file?: string; title?: string; run?: number; step?: string }
type Sheet = Omit<Yard, 'runs' | 'disputes' | 'got_ms' | 'turn'> & { since: number; runs: Run[]; gone: number[]; disputes: Invariant[] | null }

const [stall_ms, retry_ms, retry_most_ms, doubt_ms, silent_ms, stale_ms] = [15_000, 1000, 30_000, 4000, 35_000, 86_400_000]

type Hold = { failed: number; until_ms: number; timer?: ReturnType<typeof setTimeout>; waiting: Set<() => void> }

let names: string[] | null = null
let here = true
let ahead = 0
let heard_ms = 0
let turns = 0
let meeting = false
let doubt: ReturnType<typeof setTimeout> | undefined
const yards = new Map<string, Yard>()
const late = new Map<string, Yard>()
const wanted = new Set<string>()
const whole = new Set<string>()
const asking = new Set<string>()
const again = new Set<string>()
const holds = new Map<string, Hold>()
const flights = new Map<string, Promise<unknown>>()
const ears = new Set<() => void>()

const tell = () => ears.forEach((ear) => ear())

export const now_ms = () => performance.now() + (ahead || performance.timeOrigin)

export function set_clock(server_ms: number): void {
  const next = server_ms - performance.now()
  if (!ahead || next > ahead) ahead = next
}

function wake_in(hold: Hold, ms: number): void {
  clearTimeout(hold.timer)
  hold.until_ms = performance.now() + ms
  hold.timer = setTimeout(() => {
    const waiting = [...hold.waiting]
    hold.until_ms = 0
    hold.waiting.clear()
    for (const go of waiting) go()
  }, ms)
}

const left_of = (key: string) => Math.max(0, (holds.get(key)?.until_ms ?? 0) - performance.now())

function hold(key: string, go: () => void): void {
  const own = holds.get(key) ?? { failed: 0, until_ms: 0, waiting: new Set() }
  holds.set(key, own)
  own.waiting.add(go)
  if (left_of(key)) return
  own.failed = Math.min(own.failed + 1, 10)
  wake_in(own, Math.min(retry_most_ms, retry_ms * 2 ** (own.failed - 1)) * (0.75 + Math.random() / 2))
}

function free(key: string): void {
  const own = holds.get(key)
  if (own) own.failed = 0
}

function ease(): void {
  for (const [key, own] of holds) {
    if (left_of(key) <= retry_ms) continue
    own.failed = 0
    wake_in(own, retry_ms)
  }
}

export async function ask<T>(url: string, cut = new AbortController(), going = fetch(url, { signal: cut.signal })): Promise<T> {
  let timer = setTimeout(() => cut.abort(), stall_ms)
  try {
    const reply = await going
    if (!reply.ok) throw new Error('no answer')
    const now = Number(reply.headers.get('x-now'))
    if (now) set_clock(now)
    const parts: BlobPart[] = []
    const reader = reply.body!.getReader()
    for (let part = await reader.read(); !part.done; part = await reader.read()) {
      parts.push(part.value)
      clearTimeout(timer)
      timer = setTimeout(() => cut.abort(), stall_ms)
    }
    return JSON.parse(await new Blob(parts).text()) as T
  } finally {
    clearTimeout(timer)
  }
}

export function insist<T>(key: string, at: string, url: string, use: (found: T | null) => void): () => void {
  let is_over = false
  const go = (): void => {
    if (is_over) return
    if (left_of(key)) return void holds.get(key)!.waiting.add(go)
    const flight = `${key} ${at}`
    const going = flights.get(flight) ?? ask<T>(url).finally(() => flights.delete(flight))
    flights.set(flight, going)
    going.then((found) => {
      free(key)
      if (!is_over) use(found as T)
    }, () => {
      hold(key, go)
      if (!is_over) use(null)
    })
  }
  go()
  return () => {
    is_over = true
  }
}

function found(): void {
  clearTimeout(doubt)
  doubt = undefined
  heard_ms = now_ms()
  if (here) return
  here = true
  tell()
}

function doubtful(): void {
  doubt ??= setTimeout(() => {
    here = false
    tell()
  }, yards.size ? doubt_ms : 0)
}

export function lost(): void {
  doubtful()
  hold('', meet)
}

function rows_of(old: BugRow[], { rows, gone }: Sheet): BugRow[] {
  if (!rows.length && !gone.length) return old
  const all = new Map(old.map((row) => [row.id, row]))
  for (const id of gone) all.delete(id)
  for (const row of rows) all.set(row.id, row)
  return [...all.values()].sort((a, b) => a.id - b.id)
}

function keep(sheet: Sheet, turn: number, old?: Yard): boolean {
  const shown = yards.get(sheet.project)
  if (shown && sheet.boot < shown.boot && turn <= shown.turn) return false
  if (sheet.lean && shown && !shown.lean && sheet.boot === shown.boot) return true
  const same = sheet.since && old?.boot === sheet.boot ? old : undefined
  const runs = new Map<number, Run>(same?.runs)
  for (const run of sheet.runs) runs.set(run.id, run)
  const is_late = !sheet.lean && shown?.lean && shown.boot === sheet.boot && shown.version > sheet.version
  if (!sheet.lean) late.delete(sheet.project)
  ;(is_late ? late : yards).set(sheet.project, { ...sheet, turn: turns, got_ms: now_ms(), runs, code: sheet.code ?? same?.code ?? null, map: sheet.map ?? same?.map ?? null, rows: rows_of(same?.rows ?? [], sheet), piles: sheet.piles ?? same?.piles ?? null, disputes: sheet.disputes ?? same?.disputes ?? [] })
  return true
}

const key_of = (name: string, lean: boolean) => `${name} ${lean ? 'lean' : 'whole'}`

async function fetch_sheet(name: string, lean: boolean): Promise<void> {
  const key = key_of(name, lean)
  if (left_of(key)) return
  if (asking.has(key)) {
    again.add(key)
    return
  }
  asking.add(key)
  turns += 1
  const turn = turns
  const held = (!lean && late.get(name)) || yards.get(name)
  const old = held?.lean === lean && now_ms() - held.got_ms < stale_ms ? held : undefined
  let [is_kept, is_replaced] = [true, false]
  try {
    const sheet = await ask<Sheet>(`/api/yard?project=${encodeURIComponent(name)}&boot=${old?.boot ?? 0}&since=${old?.version ?? 0}&lean=${Number(lean)}`)
    const was_whole = yards.get(name)?.lean === false
    is_kept = keep(sheet, turn, old)
    is_replaced = was_whole && yards.get(name)!.lean === true && !asking.has(key_of(name, false))
    free(key)
    found()
  } catch {
    again.delete(key)
    hold(key, () => pull(name, [lean]))
    if (lean || !yards.get(name)?.lean) doubtful()
  }
  asking.delete(key)
  tell()
  if (again.delete(key) || !is_kept || (!lean && late.has(name))) pull(name, [lean])
  if (is_replaced) pull(name, [false])
}

function pull(name: string, modes = [true, false]): void {
  if (!wanted.has(name) || (names && !names.includes(name))) return
  for (const lean of modes) {
    const is_whole = yards.get(name)?.lean === false
    if (lean ? !is_whole : is_whole || whole.has(name)) void fetch_sheet(name, lean)
  }
}

async function meet(): Promise<void> {
  if (meeting || left_of('')) return
  const is_first = !names
  const early = globalThis.first
  globalThis.first = undefined
  meeting = true
  turns += 1
  const turn = turns
  try {
    const first = is_first ? await ask<{ names: string[]; yard: Sheet | null }>('/api/start', early, early?.reply) : { names: await ask<string[]>('/api/projects'), yard: null }
    names = first.names
    if (first.yard) keep(first.yard, turn)
    free('')
    found()
  } catch {
    return lost()
  } finally {
    meeting = false
  }
  tell()
  for (const name of wanted) if (!is_first || !yards.has(name)) pull(name)
}

export const is_dug = (name: string) => whole.has(name)

export function dig(name: string): void {
  if (whole.has(name)) return
  whole.add(name)
  tell()
  pull(name, [false])
}

export function want(list: string[]): void {
  const old = new Set(wanted)
  wanted.clear()
  for (const name of list) wanted.add(name)
  for (const name of list) if (!old.has(name) && (old.size || !yards.has(name))) pull(name)
}

function hear(said: string): void {
  const [name = '', version, boot] = said.split(' ')
  if (!names) return
  if (!names.includes(name)) void meet()
  const shown = yards.get(name)
  const is_new = shown?.boot !== Number(boot) || shown.version < Number(version)
  if (wanted.has(name) && is_new) pull(name)
  else found()
}

export function start(): void {
  let feed: EventSource | null = null
  let watch: ReturnType<typeof setTimeout> | undefined
  const open_in = (ms: number) => {
    clearTimeout(watch)
    watch = setTimeout(() => {
      if (ms === silent_ms) lost()
      open()
    }, ms)
  }
  const open = () => {
    feed?.close()
    feed = new EventSource('/api/live')
    open_in(silent_ms)
    feed.onmessage = (event) => {
      open_in(silent_ms)
      hear(String(event.data))
    }
    feed.onerror = () => {
      lost()
      if (feed?.readyState === EventSource.CLOSED) open_in(Math.max(retry_ms, left_of('')))
    }
  }
  void meet()
  open()
  addEventListener('online', () => {
    if (document.visibilityState !== 'visible') return
    ease()
    open()
    void meet()
  })
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') {
      ease()
      open()
      return wanted.forEach((name) => pull(name))
    }
    clearTimeout(watch)
    feed?.close()
  })
}

export function useYards(): { names: string[] | null; yards: Map<string, Yard>; here: boolean; heard_ms: number } {
  const [, turn] = useState(0)
  useLayoutEffect(() => {
    const ear = () => turn((n) => n + 1)
    ears.add(ear)
    ear()
    return () => void ears.delete(ear)
  }, [])
  return { names, yards, here, heard_ms }
}

const kept = new Map<string, Promise<unknown>>()

function answer(url: string): Promise<unknown> {
  const going = kept.get(url) ?? ask<unknown>(url)
  kept.set(url, going)
  if (kept.size > 200) kept.delete(kept.keys().next().value!)
  return going.catch(() => {
    kept.delete(url)
    return null
  })
}

export function useAnswers<T>(urls: string[]): (T | null)[] | undefined {
  const key = urls.join('\n')
  const [held, hold] = useState<{ key: string; values: unknown[] } | null>(null)
  useEffect(() => {
    if (!key) return
    let gone = false
    void Promise.all(key.split('\n').map(answer)).then((values) => !gone && hold({ key, values }))
    return () => {
      gone = true
    }
  }, [key])
  return !key ? [] : held?.key === key ? held.values as (T | null)[] : undefined
}

export function useAnswer<T>(url: string): T | null | undefined {
  const all = useAnswers<T>(url ? [url] : [])
  return url ? all && all[0]! : undefined
}

export const minute_ms = 60_000

export function useClock(on: boolean, beat_ms = 1000): number {
  const [, tick] = useState(0)
  useEffect(() => {
    if (!on) return
    const timer = setInterval(() => tick((n) => n + 1), beat_ms)
    return () => clearInterval(timer)
  }, [on, beat_ms])
  return now_ms()
}

export function useWake(until_ms: number): void {
  const [beat, tick] = useState(0)
  useEffect(() => {
    if (until_ms === Infinity) return
    const timer = setTimeout(() => tick((n) => n + 1), Math.max(0, Math.min(stale_ms, until_ms - now_ms())) + 1)
    return () => clearTimeout(timer)
  }, [until_ms, beat])
}
