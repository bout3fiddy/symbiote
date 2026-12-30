import { useEffect, useState } from 'preact/hooks'
import { coloured } from './colours'
import { api } from './links'
import { ask } from './store'
import type { Line } from './story'

export type Changed = { path: string; added: number; cut: number; rows: Line[] }

const poll_ms = 2500
const quiet_ms = 30_000
const rows_most = 400
const hunk = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/

export function painted(rows: { tone: string; text: string; n: number }[], path: string): Line[] {
  const side = (left_out: string) => coloured(rows.filter((row) => row.tone !== left_out).map((row) => row.text).join('\n'), path)
  const [was, now] = [side('add'), side('cut')]
  let [a, b] = [0, 0]
  return rows.map(({ tone, n }) => {
    const bits = (tone === 'cut' ? was[a] : now[b]) ?? []
    a += Number(tone !== 'add')
    b += Number(tone !== 'cut')
    return { n: tone === 'cut' ? null : n, text: '', tone, bits }
  })
}

export function changed_in(diff: string): Changed[] {
  return diff.split(/^diff --git /m).slice(1).flatMap((part) => {
    const all = part.split('\n')
    const start = all.findIndex((each) => hunk.test(each))
    const head = start < 0 ? all : all.slice(0, start)
    const named = (mark: string) => head.find((each) => each.startsWith(mark))?.slice(mark.length)
    const path = named('+++ b/') ?? named('--- a/') ?? ''
    if (!path || start < 0) return []
    const rows: Line[] = []
    const counts = { add: 0, cut: 0 }
    let held: { tone: string; text: string; n: number }[] = []
    let n = 0
    const close = () => {
      if (rows.length && held.length) rows.push({ n: null, text: '', tone: 'gap' })
      rows.push(...painted(held, path))
      held = []
    }
    for (const each of all.slice(start, start + rows_most)) {
      const at = hunk.exec(each)
      if (at) {
        close()
        n = Number(at[2])
        continue
      }
      const tone = each[0] === '+' ? 'add' : each[0] === '-' ? 'cut' : each[0] === ' ' ? '' : null
      if (tone === null) continue
      if (tone) counts[tone as 'add' | 'cut'] += 1
      held.push({ tone, text: each.slice(1), n })
      n += Number(tone !== 'cut')
    }
    close()
    return counts.add + counts.cut === 0 ? [] : [{ path, added: counts.add, cut: counts.cut, rows }]
  })
}

export function use_changes(runs: number[]): Map<number, string> {
  const [found, keep] = useState(new Map<number, string>())
  const key = runs.join(',')
  useEffect(() => {
    if (!key) return
    let timer: ReturnType<typeof setTimeout> | undefined
    let is_over = false
    const look = async () => {
      let wait = poll_ms
      if (document.visibilityState === 'visible') {
        const all = await Promise.all(key.split(',').map((run) => ask<{ changes: string }>(api('changes', `run=${run}`)).then(({ changes }) => [Number(run), changes] as const, () => null)))
        if (is_over) return
        if (all.every((each) => each === null)) wait = quiet_ms
        keep((old) => {
          const next = new Map(key.split(',').flatMap((run, k) => {
            const text = all[k]?.[1] ?? old.get(Number(run))
            return text === undefined ? [] : [[Number(run), text] as const]
          }))
          return next.size === old.size && [...next].every(([run, text]) => old.get(run) === text) ? old : next
        })
      }
      timer = setTimeout(() => void look(), wait)
    }
    void look()
    return () => {
      is_over = true
      clearTimeout(timer)
    }
  }, [key])
  return found
}
