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
  check: { head: string; failing: number } | null; disputes: Invariant[]; rows: BugRow[]; automatic: boolean; got_ms: number
}
export type BugRow = { id: number; after?: number; of?: number; outcome?: string; is_over: boolean; found_ms: number; settled_ms?: number; rests_until_ms?: number; rule?: number; harm?: string; file?: string; title?: string; run?: number; step?: string }
type Sheet = Omit<Yard, 'runs' | 'disputes' | 'got_ms'> & { runs: Run[]; gone: number[]; disputes: Invariant[] | null }

const [stall_ms, retry_ms, retry_most_ms, doubt_ms, silent_ms, stale_ms] = [15_000, 1000, 30_000, 4000, 35_000, 86_400_000]

let names: string[] | null = null
let here = true
let ahead = 0
let heard_ms = 0
let failed = 0
let meeting = false
let retry: ReturnType<typeof setTimeout> | undefined
let doubt: ReturnType<typeof setTimeout> | undefined
const yards = new Map<string, Yard>()
const late = new Map<string, Yard>()
const wanted = new Set<string>()
const whole = new Set<string>()
const asking = new Set<string>()
const again = new Set<string>()
const failing = new Set<string>()
const ears = new Set<() => void>()

const tell = () => ears.forEach((ear) => ear())

export async function ask<T>(url: string, cut = new AbortController(), going = fetch(url, { signal: cut.signal })): Promise<T> {
  let timer = setTimeout(() => cut.abort(), stall_ms)
  try {
    const reply = await going
    if (!reply.ok) throw new Error('no answer')
    const now = Number(reply.headers.get('x-now'))
    if (now) ahead = now - Date.now()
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

function found(): void {
  clearTimeout(doubt)
  doubt = undefined
  if (!failing.size) failed = 0
  heard_ms = now_ms()
  if (here) return
  here = true
  tell()
}

const wait_of = () => Math.min(retry_most_ms, retry_ms * 2 ** failed) * (0.75 + Math.random() / 2)

export function lost(is_doubtful = true): void {
  if (is_doubtful) doubt ??= setTimeout(() => {
    here = false
    tell()
  }, yards.size ? doubt_ms : 0)
  if (retry) return
  retry = setTimeout(() => {
    retry = undefined
    void meet()
  }, wait_of())
  failed = Math.min(failed + 1, 10)
}

function rows_of(old: BugRow[], { rows, gone }: Sheet): BugRow[] {
  if (!rows.length && !gone.length) return old
  const all = new Map(old.map((row) => [row.id, row]))
  for (const id of gone) all.delete(id)
  for (const row of rows) all.set(row.id, row)
  return [...all.values()].sort((a, b) => a.id - b.id)
}

function keep(sheet: Sheet, old?: Yard): void {
  const shown = yards.get(sheet.project)
  if (sheet.lean && shown && !shown.lean) return
  const same = old?.boot === sheet.boot ? old : undefined
  const runs = new Map<number, Run>(same?.runs)
  for (const run of sheet.runs) runs.set(run.id, run)
  const is_late = !sheet.lean && shown?.lean && shown.boot === sheet.boot && shown.version > sheet.version
  if (!sheet.lean) late.delete(sheet.project)
  ;(is_late ? late : yards).set(sheet.project, { ...sheet, got_ms: now_ms(), runs, code: sheet.code ?? same?.code ?? null, map: sheet.map ?? same?.map ?? null, rows: rows_of(same?.rows ?? [], sheet), piles: sheet.piles ?? same?.piles ?? null, disputes: sheet.disputes ?? same?.disputes ?? [] })
}

async function fetch_sheet(name: string, lean: boolean): Promise<void> {
  const key = `${name} ${lean}`
  if (asking.has(key)) {
    again.add(key)
    return
  }
  asking.add(key)
  const held = (!lean && late.get(name)) || yards.get(name)
  const old = held?.lean === lean && now_ms() - held.got_ms < stale_ms ? held : undefined
  try {
    const sheet = await ask<Sheet>(`/api/yard?project=${encodeURIComponent(name)}&boot=${old?.boot ?? 0}&since=${old?.version ?? 0}&lean=${Number(lean)}`)
    keep(sheet, old)
    failing.delete(key)
    if (!lean) failing.delete(`${name} true`)
    found()
  } catch {
    again.delete(key)
    const shown = yards.get(name)
    if (!lean || shown?.lean !== false) failing.add(key)
    lost(lean || !shown?.lean)
  }
  asking.delete(key)
  tell()
  if (again.delete(key) || (!lean && late.has(name) && !failing.has(key))) pull(name)
}

function pull(name: string): void {
  if (names && !names.includes(name)) return
  const is_whole = yards.get(name)?.lean === false
  if (!is_whole) void fetch_sheet(name, true)
  if (is_whole || (whole.has(name) && !(retry && failing.has(`${name} false`)))) void fetch_sheet(name, false)
}

async function meet(): Promise<void> {
  if (meeting) return
  const is_first = !names
  const early = globalThis.first
  globalThis.first = undefined
  meeting = true
  try {
    const first = is_first ? await ask<{ names: string[]; yard: Sheet | null }>('/api/start', early, early?.reply) : { names: await ask<string[]>('/api/projects'), yard: null }
    names = first.names
    if (first.yard) keep(first.yard)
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
  void fetch_sheet(name, false)
}

export function want(list: string[]): void {
  const old = new Set(wanted)
  wanted.clear()
  for (const name of list) {
    wanted.add(name)
    if (!old.has(name) && (old.size || !yards.has(name))) pull(name)
  }
  for (const name of old) if (!wanted.has(name)) for (const lean of [true, false]) failing.delete(`${name} ${lean}`)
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
      const [name = '', version = ''] = String(event.data).split(' ')
      if (!names) return
      if (!names.includes(name)) void meet()
      if (wanted.has(name) && yards.get(name)?.version !== Number(version)) pull(name)
      else found()
    }
    feed.onerror = () => {
      lost()
      if (feed?.readyState === EventSource.CLOSED) open_in(wait_of())
    }
  }
  void meet()
  open()
  addEventListener('online', () => {
    if (document.visibilityState !== 'visible') return
    failed = 0
    open()
    void meet()
  })
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') {
      open()
      return wanted.forEach(pull)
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

export const now_ms = () => Date.now() + ahead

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
