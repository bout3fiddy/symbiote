import { useEffect, useState } from 'preact/hooks'

export type Step = { action: string; started_ms: number; ms: number | null; result: string; reason: string | null; model: string | null; usd: number; tokens: number }
export type Run = {
  id: number; file: string; home: string; lens: string; started_ms: number; finished_ms: number | null
  outcome: string | null; title: string | null; severity: string | null; story: string | null; steps: Step[]; noted: boolean
}
export type Fn = { name: string; line: number; lines: number; branches: number }
export type File = {
  path: string; lines: number; branches: number; hardest: Fn | null
  month: number; edits: number; fixes: number; edited_ms: number
}
export type Day = { day: string; code: number; tests: number; commits: number }
export type Code = { head: string; files: File[]; days: Day[] }
export type Atlas = { areas: { name: string; words: string[] }[]; of: number[]; links: [number, number, number, number, number][]; noted: number }
export type Budget = Record<string, Record<string, unknown> | boolean | number>
export type Yard = {
  boot: number; version: number; now_ms: number; project: string; branch: string; reading: boolean
  active: number[]; budget: Budget | null; runs: Map<number, Run>; code: Code | null; map: Atlas | null; ahead_ms: number
}
type Sheet = Omit<Yard, 'runs' | 'ahead_ms'> & { runs: Run[] }

let yard: Yard | null = null
let here = true
let asking = false
let again = false
let retry: ReturnType<typeof setTimeout> | undefined
const ears = new Set<() => void>()

const tell = () => ears.forEach((ear) => ear())

async function pull(): Promise<void> {
  if (asking) {
    again = true
    return
  }
  asking = true
  try {
    const reply = await fetch(`/api/yard?boot=${yard?.boot ?? 0}&since=${yard?.version ?? 0}`)
    if (!reply.ok) throw new Error('no answer')
    const sheet = (await reply.json()) as Sheet
    const same = yard?.boot === sheet.boot
    const runs = same && yard ? new Map(yard.runs) : new Map<number, Run>()
    for (const run of sheet.runs) runs.set(run.id, run)
    yard = { ...sheet, runs, code: sheet.code ?? (same ? yard?.code ?? null : null), map: sheet.map ?? (same ? yard?.map ?? null : null), ahead_ms: sheet.now_ms - Date.now() }
    here = true
  } catch {
    here = false
    clearTimeout(retry)
    retry = setTimeout(() => void pull(), 1500)
  }
  asking = false
  tell()
  if (again) {
    again = false
    void pull()
  }
}

export function start(): void {
  let feed: EventSource | null = null
  const open = () => {
    feed?.close()
    feed = new EventSource('/api/live')
    feed.onmessage = (event) => {
      if (!yard || Number(event.data) !== yard.version || !here) void pull()
    }
    feed.onerror = () => {
      here = false
      tell()
    }
  }
  open()
  document.addEventListener('visibilitychange', () => {
    if (document.visibilityState === 'visible') open()
    else feed?.close()
  })
}

export function useYard(): { yard: Yard | null; here: boolean } {
  const [, turn] = useState(0)
  useEffect(() => {
    const ear = () => turn((n) => n + 1)
    ears.add(ear)
    return () => void ears.delete(ear)
  }, [])
  return { yard, here }
}

const kept = new Map<string, Promise<unknown>>()

export function useAnswer<T>(url: string): T | null | undefined {
  const [held, hold] = useState<{ url: string; value: T | null } | null>(null)
  useEffect(() => {
    if (!url) return
    let gone = false
    const ask = kept.get(url) ?? fetch(url).then((reply) => (reply.ok ? reply.json() : null))
    kept.set(url, ask)
    if (kept.size > 200) kept.delete(kept.keys().next().value!)
    ask.then((value) => !gone && hold({ url, value: value as T | null }), () => {
      kept.delete(url)
      if (!gone) hold({ url, value: null })
    })
    return () => {
      gone = true
    }
  }, [url])
  return held?.url === url ? held.value : undefined
}

export function useClock(on: boolean): number {
  const [now, tick] = useState(Date.now())
  useEffect(() => {
    if (!on) return
    const timer = setInterval(() => tick(Date.now()), 1000)
    return () => clearInterval(timer)
  }, [on])
  return now + (yard?.ahead_ms ?? 0)
}
