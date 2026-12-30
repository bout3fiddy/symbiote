import { useLayoutEffect, useMemo, useRef } from 'preact/hooks'
import type { Changed } from '../changes'
import type { Facts } from '../facts'
import { base } from '../facts'
import { at as moved_to, hop } from '../hop'
import { api, to_inside } from '../links'
import type { Hop, Move } from '../moves'
import { place_of, said_of } from '../moves'
import { Agent, Words } from '../parts'
import { useAnswer } from '../store'

export type Visit = { key: string; row: string; hop: Hop; says: string; failed: boolean; passed: boolean }
export type Sheet = { id: string; name: string; path: string; place: string; nr: number }

const [sheet_least, sheets_most, visits_most] = [150, 7, 28]
const [head_high, page_high, page_least, apart] = [30, 210, 56, 24]
const [body, lean] = [32, 12]
const [rows_most, columns] = [105, 100]
const jump = 46

function known_as(path: string, facts: Facts): string {
  if (!path || facts.by_path.has(path)) return path
  const like = facts.files.filter((file) => file.path.endsWith(`/${path}`))
  return like.length === 1 ? like[0]!.path : path
}

const row_of = ({ path, verb, word }: Hop, facts: Facts) => known_as(path, facts) || (verb === 'Testing' ? 'All tests' : word === 'the latest change' ? 'Its own change' : 'All files')

export function visits_of(past: { hop: Hop; move: Move }[], facts: Facts): Visit[] {
  return [...past].reverse().slice(-visits_most).map(({ hop: each, move }) => {
    const is_tested = each.verb === 'Testing' && move.is_done && move.code !== null
    return { key: `${move.nr} ${each.verb} ${each.path} ${each.from} ${each.word}`, row: row_of(each, facts), hop: each, says: said_of(each), failed: is_tested && move.code !== 0, passed: is_tested && move.code === 0 }
  })
}

export const first_of = (file: string, facts: Facts): Visit => ({ key: 'first', row: known_as(file, facts), hop: { nr: -1, verb: 'Searching', path: file, from: 0, to: 0, word: '' }, says: '', failed: false, passed: false })

export function use_sheets(visits: Visit[], facts: Facts, room: number, step: number): Sheet[] {
  const seats = useRef<string[]>([])
  const latest_step = useRef(step)
  if (latest_step.current !== step) seats.current = []
  latest_step.current = step
  const latest = [...new Set([...visits].reverse().map(({ row }) => row))].slice(0, room)
  const wanted = new Set(latest)
  const next = seats.current.filter((row, k) => k < room || wanted.has(row)).slice(0, room)
  const fresh = [...latest].reverse().filter((row) => !next.includes(row))
  for (const row of fresh) {
    const free = next.length < room ? next.length : next.findIndex((each) => !wanted.has(each))
    next[free] = row
  }
  seats.current = next
  const places = [...new Set(next.flatMap((row) => place_of(row, facts.by_path) || []))]
  return next.map((id) => {
    const place = place_of(id, facts.by_path)
    return { id, name: base(id), path: /\.\w+$/.test(id) ? id : '', place, nr: places.indexOf(place) + 1 }
  })
}

function print_of(text: string): { d: string; lines: number } {
  const all = text.split('\n')
  const step = Math.max(1, all.length / rows_most)
  const rows = Array.from({ length: Math.min(rows_most, all.length) }, (_, k) => {
    const line = all[Math.floor(k * step)]!.replace(/\t/g, '  ')
    const start = line.length - line.trimStart().length
    const end = Math.min(columns, line.trimEnd().length)
    return end > start ? `M${start} ${(k * step + step / 2).toFixed(1)}H${end}` : ''
  })
  return { d: rows.join(''), lines: all.length }
}

const high_of = (lines: number) => Math.round(Math.max(page_least, Math.min(page_high, lines * 1.2)))

function Page({ sheet, head, visits, at, changed, wide, x, measured }: { sheet: Sheet; head: string; visits: Visit[]; at: number; changed: Changed | undefined; wide: number; x: number; measured: (id: string, lines: number) => void }) {
  const { id, name, path, place, nr } = sheet
  const source = useAnswer<{ text: string }>(head && path ? api('source', `head=${head}&path=${encodeURIComponent(path)}`) : '')
  const print = useMemo(() => (source ? print_of(source.text) : null), [source])
  const own = visits.flatMap((visit, k) => (visit.row === id && k <= at ? [visit] : []))
  const lines = print?.lines ?? 0
  if (lines || source === null) measured(id, lines)
  const high = path && source !== null ? high_of(lines || page_high) : page_least
  const y_of = (line: number) => (Math.min(line, lines) / Math.max(1, lines)) * high
  const is_here = visits[at]?.row === id
  const wrote = own.some(({ hop: each }) => each.verb === 'Writing') || at === visits.length - 1
  const added = wrote ? (changed?.rows ?? []).filter(({ tone, n }) => tone === 'add' && n) : []
  const tested = own.findLast(({ passed, failed }) => passed || failed)
  return (
    <a class="folio" data-here={is_here ? '' : undefined} data-new={own.length ? undefined : ''} data-loose={path ? undefined : ''} {...(place ? { href: to_inside('file', place) } : {})} title={id} style={{ width: wide, left: x }}>
      <span class="folio-name">{nr > 0 && <b class="nr">{nr}</b>}<Words kind="small" firm cut>{name}</Words></span>
      <span class="leaf-of" style={{ height: high }}>
        {print && <svg width="100%" height={high} viewBox={`-4 0 ${columns + 8} ${lines}`} preserveAspectRatio="none" aria-hidden="true">
          {own.map(({ key, hop: each }) => each.verb === 'Reading' && <rect key={key} class="seen" x={-4} width={columns + 8} y={each.to ? each.from - 1 : 0} height={each.to ? Math.max(lines / 60, Math.min(lines, each.to) - each.from + 1) : lines} />)}
          <path d={print.d} />
          {added.map(({ n }) => <rect key={n} class="made" x={-4} width={columns + 8} y={n! - 1} height={Math.max(1, lines / high)} />)}
        </svg>}
        {is_here && visits[at]!.hop.to > 0 && lines > 0 && <i class="eye-line" style={{ top: y_of(visits[at]!.hop.from) }} />}
        {tested && <span class="verdict" data-failed={tested.failed ? '' : undefined}><svg width="14" height="14" viewBox="0 0 12 12"><path d={tested.failed ? 'M2 2L10 10M10 2L2 10' : 'M1 6.5L4.5 10L11 2.5'} fill="none" stroke="currentColor" stroke-width="2.5" /></svg></span>}
      </span>
    </a>
  )
}

function Walker({ spot, does, wears, seed }: { spot: { x: number; y: number }; does: string; wears: string; seed: number }) {
  const own = useRef<HTMLSpanElement>(null)
  const last = useRef(spot)
  useLayoutEffect(() => {
    const from = last.current
    own.current!.style.transform = moved_to(spot)
    if (from.x !== spot.x || from.y !== spot.y) hop(own.current!, from, spot, { high: from.x === spot.x ? 0 : jump })
    last.current = spot
  }, [spot.x, spot.y])
  return <span class="reader-of" ref={own}><Agent size={body} does={does} wears={wears} seed={seed} /></span>
}

export const room_in = (wide: number) => Math.max(2, Math.min(sheets_most, Math.floor((wide + apart) / (sheet_least + apart))))

export function Desk({ facts, visits, sheets, at, head, changes, does, wears, seed, wide }: { facts: Facts; visits: Visit[]; sheets: Sheet[]; at: number; head: string; changes: Changed[]; does: string; wears: string; seed: number; wide: number }) {
  const lines = useRef(new Map<string, number>())
  const room = room_in(wide)
  const each = Math.floor((wide - lean - apart * (room - 1)) / room)
  const x_of = (k: number) => lean + k * (each + apart)
  const visit = visits[at]
  const slot = Math.max(0, sheets.findIndex(({ id }) => id === visit?.row))
  const known = visit ? lines.current.get(visit.row) : undefined
  const total = known ?? facts.by_path.get(visit?.row ?? '')?.lines ?? 0
  const high = visit?.hop.path && known !== 0 ? high_of(total || page_high) : page_least
  const down = visit?.hop.to && total ? Math.min(1, visit.hop.from / total) * high : high * 0.25
  const spot = { x: x_of(slot) - lean, y: Math.round(head_high + Math.max(0, Math.min(high - body, down - body / 2))) }
  return (
    <div class="desk" style={{ height: head_high + page_high + 4 }}>
      {sheets.map((sheet, k) => <Page key={`${k} ${sheet.id}`} sheet={sheet} head={head} visits={visits} at={at} changed={changes.find(({ path }) => path === sheet.path)} wide={each} x={x_of(k)} measured={(id, count) => lines.current.set(id, count)} />)}
      {visit && <Walker spot={spot} does={does} wears={wears} seed={seed} />}
    </div>
  )
}
