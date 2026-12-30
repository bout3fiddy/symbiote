import { useEffect, useLayoutEffect, useState } from 'preact/hooks'

export type Step = { action: string; started_ms: number; ms: number | null; result: string; reason: string | null; model: string | null; usd: number; tokens: number }
export type End = {
  kind: 'clean' | 'alarm' | 'aside' | 'failed' | 'ready' | 'fixed' | 'declined' | 'paused' | 'lost'; said: string
  bug: ['open' | 'ready' | 'fixed' | 'quiet', string] | null
}
export type Run = {
  id: number; row: number | null; about?: number | null; file: string; home: string; lens: string; started_ms: number; finished_ms: number | null
  end: End; merged: boolean; with?: number[]; title: string | null; severity: string | null; story: string | null; test: string | null; steps: Step[]; earlier: Step[]; hunt_usd: number; noted: boolean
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
  boot: number; version: number; now_ms: number; project: string; branch: string; reading: boolean; unread: string[]; running: boolean; paused: boolean; hunts: number | null
  active: number[]; places?: number; piles?: { kept_for_finding: number; piles: { tie: 'alone' | 'file' | 'rule'; rule: number | null; leaves_ms: number | null; bugs: number[] }[] } | null; budget: Budget | null; runs: Map<number, Run>; code: Code | null; map: Atlas | null; invariants: number; ahead_ms: number
  check: { head: string; failing: number } | null; disputes: Invariant[]; rows: BugRow[]; automatic: boolean
}
export type BugRow = { id: number; after?: number; of?: number; outcome?: string; is_over: boolean; found_ms: number; settled_ms?: number; rests_until_ms?: number; rule?: number; harm?: string; file?: string; title?: string; run?: number; step?: string }
type Sheet = Omit<Yard, 'runs' | 'rows' | 'ahead_ms'> & { runs: Run[]; rows: BugRow[] | null }

let names: string[] | null = null
let here = true
let ahead = 0
let retry: ReturnType<typeof setTimeout> | undefined
const yards = new Map<string, Yard>()
const wanted = new Set<string>()
const asking = new Set<string>()
const again = new Set<string>()
const ears = new Set<() => void>()

const tell = () => ears.forEach((ear) => ear())

export async function ask<T>(url: string): Promise<T> {
  const reply = await fetch(url)
  if (!reply.ok) throw new Error('no answer')
  return (await reply.json()) as T
}

function lost(): void {
  here = false
  retry ??= setTimeout(() => {
    retry = undefined
    void meet()
  }, 1500)
}

function keep(sheet: Sheet): void {
  const old = yards.get(sheet.project)
  const same = old?.boot === sheet.boot ? old : undefined
  const runs = new Map<number, Run>(same?.runs)
  for (const run of sheet.runs) runs.set(run.id, run)
  ahead = sheet.now_ms - Date.now()
  yards.set(sheet.project, { ...sheet, runs, code: sheet.code ?? same?.code ?? null, map: sheet.map ?? same?.map ?? null, rows: sheet.rows ?? same?.rows ?? [], piles: sheet.piles ?? same?.piles ?? null, ahead_ms: ahead })
}

async function pull(name: string): Promise<void> {
  if (names && !names.includes(name)) return
  if (asking.has(name)) {
    again.add(name)
    return
  }
  asking.add(name)
  const old = yards.get(name)
  try {
    keep(await ask<Sheet>(`/api/yard?project=${encodeURIComponent(name)}&boot=${old?.boot ?? 0}&since=${old?.version ?? 0}`))
    here = true
  } catch {
    lost()
  }
  asking.delete(name)
  tell()
  if (again.delete(name)) void pull(name)
}

async function meet(): Promise<void> {
  try {
    names = await ask<string[]>('/api/projects')
    here = true
  } catch {
    lost()
  }
  tell()
  if (here) for (const name of wanted) void pull(name)
}

export function want(list: string[]): void {
  const old = new Set(wanted)
  wanted.clear()
  for (const name of list) {
    wanted.add(name)
    if (!old.has(name)) void pull(name)
  }
}

export function start(): void {
  let feed: EventSource | null = null
  const open = () => {
    feed?.close()
    feed = new EventSource('/api/live')
    feed.onopen = () => {
      for (const name of wanted) void pull(name)
    }
    feed.onmessage = (event) => {
      const [name = '', version = ''] = String(event.data).split(' ')
      if (!names?.includes(name)) void meet()
      if (wanted.has(name) && (!here || yards.get(name)?.version !== Number(version))) void pull(name)
    }
    feed.onerror = () => {
      here = false
      tell()
    }
  }
  void meet()
  open()
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') open()
    else feed?.close()
  })
}

export function useYards(): { names: string[] | null; yards: Map<string, Yard>; here: boolean } {
  const [, turn] = useState(0)
  useLayoutEffect(() => {
    const ear = () => turn((n) => n + 1)
    ears.add(ear)
    ear()
    return () => void ears.delete(ear)
  }, [])
  return { names, yards, here }
}

export const now_ms = () => Date.now() + ahead

const kept = new Map<string, Promise<unknown>>()

function answer(url: string): Promise<unknown> {
  const going = kept.get(url) ?? fetch(url).then((reply) => (reply.ok ? reply.json() : null))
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

export function useFirst<T>(urls: string[]): { at: number; value: T } | null | undefined {
  const key = urls.join('\n')
  const [held, hold] = useState<{ key: string; found: { at: number; value: T } | null } | null>(null)
  useEffect(() => {
    if (!key) return
    let gone = false
    const seek = async () => {
      for (const [at, url] of key.split('\n').entries()) {
        const value = (await answer(url)) as T | null
        if (gone) return
        if (value !== null) return hold({ key, found: { at, value } })
      }
      hold({ key, found: null })
    }
    void seek()
    return () => {
      gone = true
    }
  }, [key])
  return held?.key === key ? held.found : undefined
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
