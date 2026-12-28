import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks'
import type { Spot } from './hop'
import { at as put, hop, is_calm } from './hop'
import type { Hop } from './moves'
import { Agent, Code } from './parts'
import type { Line } from './story'
import { place } from './story'

export type Scene = { key: string; rows: Line[]; steps: number[]; beat_ms: number; none: string }

const lines_most = 60
const finds_most = 8
const read_ms = 700
const find_ms = 1800
const body_size = 28
const above = 104

const steps_of = (rows: Line[], tones: string[]) => rows.flatMap((row, k) => (tones.includes(row.tone) ? [k] : []))
const lit = (rows: Line[]) => rows.map((row) => (row.tone === 'mark' ? { ...row, tone: 'now' } : row))

export const hits_of = (text: string, { word }: Hop) => (word ? text.split('\n').flatMap((each, k) => (each.includes(word) ? [k + 1] : [])) : [])

export function scene_of(text: string, found: Hop, path: string): Scene {
  const key = `${found.nr} ${path} ${found.from} ${found.word}`
  const all = text.split('\n')
  const hits = hits_of(text, found).slice(0, finds_most)
  if (found.verb === 'Searching' && !hits.length) return { key, rows: [], steps: [], beat_ms: find_ms, none: found.word ? `No line has exactly ${found.word}` : 'Searching the whole file' }
  const cites = hits.length ? hits.map((line) => ({ file: path, line, end: line })) : [{ file: path, line: Math.min(Math.max(1, found.from), all.length), end: Math.min(found.to || lines_most, all.length) }]
  const rows = lit(place(text, cites, path, lines_most))
  return { key, rows, steps: steps_of(rows, ['now']), beat_ms: hits.length ? find_ms : read_ms, none: '' }
}

export function scene_changed(rows: Line[], path: string): Scene {
  const steps = steps_of(rows, ['add', 'cut']).slice(-1)
  return { key: `changed ${path}`, rows, steps, beat_ms: read_ms, none: '' }
}

export function Stand({ scene, does, wears, seed }: { scene: Scene; does: string; wears: string; seed: number }) {
  const [step, walk] = useState(0)
  const box = useRef<HTMLDivElement>(null)
  const roll = useRef<HTMLDivElement>(null)
  const body = useRef<HTMLSpanElement>(null)
  const last = useRef<Spot | null>(null)
  const { rows, steps, beat_ms } = scene
  const row = steps[Math.min(step, steps.length - 1)] ?? 0
  useEffect(() => {
    if (is_calm() || steps.length < 2) return
    const timer = setInterval(() => walk((k) => Math.min(k + 1, steps.length - 1)), beat_ms)
    return () => clearInterval(timer)
  }, [steps.length, beat_ms])
  const settle = () => {
    const [outer, inner, own] = [box.current!, roll.current!, body.current!]
    const all = inner.querySelectorAll('[layer-name="Lines"] > *')
    const here = all[row]
    own.hidden = !here
    if (!here) return
    const top = here.getBoundingClientRect().top - inner.getBoundingClientRect().top
    const gone = Math.max(0, Math.min(top - above, inner.offsetHeight - outer.clientHeight))
    const spot = { x: 5, y: Math.max(0, top - gone + 10 - body_size / 2) }
    inner.style.transform = `translateY(${-gone}px)`
    all.forEach((each) => each.toggleAttribute('data-here', each === here))
    own.style.transform = put(spot)
    if (!last.current) hop(own, { x: spot.x, y: spot.y - 60 }, spot, { high: 0, fade: 'in' })
    else if (last.current.y !== spot.y) hop(own, last.current, spot, { high: 12 })
    last.current = spot
  }
  useLayoutEffect(settle, [row, rows])
  useLayoutEffect(() => {
    const watch = new ResizeObserver(() => requestAnimationFrame(() => box.current && settle()))
    watch.observe(box.current!)
    return () => watch.disconnect()
  }, [row, rows])
  return (
    <div class="stand" ref={box}>
      <div class="roll fresh" ref={roll}><Code says={[]} lines={rows} /></div>
      <span class="worker" ref={body}><Agent size={body_size} does={does} wears={wears} seed={seed} /></span>
    </div>
  )
}
