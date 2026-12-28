import { useRef, useState } from 'preact/hooks'
import type { Shown } from '../care'
import { reasons_of } from '../care'
import type { Facts } from '../facts'
import { base, many } from '../facts'
import { api, fn_token, to_inside } from '../links'
import { Bars, Code, Empty, Figure, Row, State, Strand, Words } from '../parts'
import { useAnswer } from '../store'
import { place } from '../story'
import { Wide } from '../whole'
import type { Fn, Turn } from './shared'
import { use_cites, use_past } from './shared'

const whole_most = 90
const rows_most = 6
const window_lines = 12
const crowd_least = 4
const kinds: Record<string, string> = { if: 'If', loop: 'Loop', case: 'Case of a switch', catch: 'When something fails', both: 'Both must be true, &&', either: 'One is enough, ||', missing: 'If a value is missing, ??', choice: 'One value or the other, ? :' }

export function Tangled({ path, functions }: { path: string; functions: Fn[] }) {
  if (!functions.length) return <></>
  const shown = functions.slice(0, rows_most)
  return <div class="list">{shown.map((each, k) => <Row key={fn_token(path, each)} href={to_inside('fn', fn_token(path, each))} title={each.name} note={`Line ${each.line}, ${many(each.lines, 'line')} long`} end={<Words firm>{many(each.branches, 'path')}</Words>} last={k === shown.length - 1} />)}</div>
}

function crowded(turns: Turn[]): { from: number; to: number; count: number } {
  return turns.reduce((best, { line }) => {
    const near = turns.filter((each) => each.line >= line && each.line < line + window_lines)
    return near.length > best.count ? { from: line, to: Math.max(...near.map((each) => each.line)), count: near.length } : best
  }, { from: 0, to: 0, count: 0 })
}

export function FnIn({ facts, shown, token, now }: { facts: Facts; shown: Shown; token: string; now: number }) {
  const { file } = shown
  const [line, name] = [Number(token.split(':')[0]), token.split(':')[1]]
  const [only, pick] = useState('')
  const box = useRef<HTMLDivElement>(null)
  const { bugs } = reasons_of(facts, shown, now)
  const past = use_past(file.path)
  const found = use_cites(facts, file.path, bugs)
  const source = useAnswer<{ text: string }>(api('source', `head=&path=${encodeURIComponent(file.path)}`))
  if (past === undefined || found === undefined || source === undefined) return <div class="wait" />
  const fn = past?.functions.filter((each) => each.name === name).sort((a, b) => Math.abs(a.line - line) - Math.abs(b.line - line))[0]
  if (!fn) return <Empty title="That function is not here" body="It was renamed or taken out, or it is no longer one of the hardest in its file." mood="asleep" />
  const turns = fn.forks ?? []
  const end = fn.line + fn.lines - 1
  const counts = Object.keys(kinds).map((kind) => ({ kind, count: turns.filter((turn) => turn.kind === kind).length })).filter(({ count }) => count > 0).sort((a, b) => b.count - a.count)
  const top = Math.max(1, ...counts.map(({ count }) => count))
  const wanted = turns.filter((turn) => !only || turn.kind === only)
  const lines = [...new Set(wanted.map((turn) => turn.line))]
  const cited = found.at.filter(({ from, to }) => from <= end && to >= fn.line)
  const inside = bugs.filter(({ id }) => cited.some(({ bug }) => bug === id))
  const crowd = crowded(turns)
  const all = fn.lines <= whole_most
  const cites = all ? [{ file: file.path, line: fn.line, end }] : lines.map((at) => ({ file: file.path, line: at, end: at }))
  const is_turn = new Set(lines)
  const is_bug = (n: number) => cited.some(({ from, to }) => n >= from && n <= to)
  const code = source ? place(source.text, cites, file.path, all ? fn.lines : 1).filter(({ n }) => n === null || n >= fn.line && n <= end).map((row) => ({ ...row, tone: row.n === null ? row.tone : is_bug(row.n) ? 'mark' : is_turn.has(row.n) ? 'turn' : '' })) : []
  const marks = [...cited.map(({ from, to }) => ({ id: String(Math.max(from, fn.line)), from: from - fn.line + 1, to: to - fn.line + 1, tone: 'bug' as const })), ...lines.map((at) => ({ id: String(at), from: at - fn.line + 1, to: at - fn.line + 1, tone: 'hard' as const }))]
  const press = (e: MouseEvent) => {
    const at = (e.target as Element).closest('[data-mark]')?.getAttribute('data-mark')
    const row = at && box.current?.querySelector(`[data-line="${at}"]`)
    if (!row) return
    box.current!.querySelectorAll('[data-found]').forEach((each) => each.removeAttribute('data-found'))
    row.setAttribute('data-found', '')
    row.scrollIntoView({ block: 'center', behavior: 'smooth' })
  }
  const choose = (e: MouseEvent) => {
    const row = (e.target as Element).closest('a')
    const at = row ? [...row.parentElement!.children].indexOf(row) : -1
    const kind = counts[at]?.kind
    if (kind) pick(kind === only ? '' : kind)
  }
  return (
    <>
      <div class="told"><div><Words kind="figure">{fn.name}</Words><Words firm tone="quiet">{`In ${base(file.path)}, lines ${fn.line} to ${end}`}</Words></div></div>
      <div class="figures">
        <Figure value={String(fn.branches)} label={fn.branches === 1 ? 'path through it' : 'paths through it'} />
        <Figure value={String(fn.lines)} label={fn.lines === 1 ? 'line' : 'lines'} />
        <Figure value={String(inside.length)} label={inside.length === 1 ? 'open bug in it' : 'open bugs in it'} tone={inside.length ? 'bug' : 'ink'} />
      </div>
      {counts.length > 0 && <section class="part">
        <div><Words kind="title">What makes the paths</Words><Words kind="small" tone="quiet">{`One way straight through, and one more for each of the ${many(turns.length, 'place')} where it can turn. Press a kind to see only those.`}</Words></div>
        <div class="kinds" onClick={choose}><Bars rows={counts.map(({ kind, count }) => ({ name: kinds[kind]!, said: String(count), href: '', parts: [{ share: count / top, tone: !only || only === kind ? 'plain' : 'bare' }] }))} /></div>
      </section>}
      <section class="part">
        <div><Words kind="title">Where they are</Words><Words kind="small" tone="quiet">{`${crowd.count >= crowd_least ? `The most crowded part is lines ${crowd.from} to ${crowd.to}, with ${many(crowd.count, 'turn')}. ` : ''}${turns.length ? 'Dark is a line where it can turn, press one to find it below.' : 'The server that is running does not send the places yet.'}`}</Words></div>
        <div class="strand" onClick={press}><Wide>{(wide) => <Strand lines={fn.lines} marks={marks} ground="bare" wide={wide} />}</Wide></div>
        <div class="turns" ref={box}>{code.length > 0 && <Code says={[...(turns.length ? [{ tone: 'turn', word: only ? kinds[only]! : 'Where it can turn' }] : []), ...(cited.length ? [{ tone: 'mark', word: found.is_moved ? 'Where a bug was when found' : 'Where a bug is' }] : [])]} lines={code} />}</div>
      </section>
      {inside.length > 0 && <section class="part"><div><Words kind="title">Bugs in it</Words></div><div class="list">{inside.map(({ id, title, severity }, k) => <Row key={id} href={to_inside('bug', id)} title={title} note="" end={<State kind={severity} />} last={k === inside.length - 1} />)}</div></section>}
      <div class="foot"><Words kind="small" tone="quiet">Counted from the code itself, each time it changes.</Words></div>
    </>
  )
}
