import type { Facts, Rated } from './facts'
import { ago, many } from './facts'
import type { Severity } from './health'
import { bugs_by, files_by, severities, severity_of } from './health'

export type Mood = 'bad' | 'some' | 'bare' | 'good'
export type Shown = { file: Rated; state: string }
export type AreaCare = { name: string; mood: Mood; said: string; open: number; files: Shown[]; parts: { tone: string; share: number }[] }

const trouble_most = 0.1
const known_least = 0.4
const serious = new Set<string>(['critical', 'high'])
const tones = [...severities, 'claimed', 'checked', 'changed', 'bare']
export const mood_words: Record<Mood, string> = { bad: 'Needs care', some: 'Worth watching', bare: 'Not well known', good: 'In good shape' }

export const is_bad = (state: string) => severities.includes(state as Severity)

function said_of(open: number, trouble: number, known: number): string {
  if (open > 0) return `${many(open, 'open bug')}, in ${Math.max(1, Math.round(100 * trouble))}% of its code`
  return known < known_least ? `No open bug, but only ${Math.round(100 * known)}% read since it changed` : `No open bug, ${Math.round(100 * known)}% read since it changed`
}

export function care_of(name: string, files: Shown[]): AreaCare {
  const all = Math.max(1, files.reduce((sum, { file }) => sum + file.lines, 0))
  const share = (tone: string) => files.reduce((sum, { file, state }) => sum + (state === tone ? file.lines : 0), 0) / all
  const parts = tones.map((tone) => ({ tone: tone as string, share: share(tone) }))
  const open = files.reduce((sum, { file }) => sum + file.open, 0)
  const trouble = parts.filter(({ tone }) => is_bad(tone)).reduce((sum, part) => sum + part.share, 0)
  const known = share('checked')
  const is_serious = trouble >= trouble_most || files.some(({ state }) => serious.has(state))
  const mood = open > 0 ? (is_serious ? 'bad' : 'some') : known < known_least ? 'bare' : 'good'
  return { name, mood, open, files, parts, said: said_of(open, trouble, known) }
}

const order: Mood[] = ['bad', 'some', 'bare', 'good']
const trouble_in = ({ parts }: AreaCare) => parts.filter(({ tone }) => is_bad(tone)).reduce((sum, part) => sum + part.share, 0)

export function areas_by(facts: Facts, shown: Shown[]): AreaCare[] {
  return facts.areas.map((name) => care_of(name, shown.filter(({ file }) => file.area === name)))
    .sort((a, b) => order.indexOf(a.mood) - order.indexOf(b.mood) || trouble_in(b) - trouble_in(a) || a.files.length - b.files.length)
}

export const worst_of = (shown: Shown[]) =>
  shown.filter(({ state }) => is_bad(state)).sort((a, b) => severities.indexOf(a.state as Severity) - severities.indexOf(b.state as Severity) || b.file.risk - a.file.risk)[0]

export const risky = (shown: Shown[]) => [...shown].sort((a, b) => b.file.risk - a.file.risk || b.file.lines - a.file.lines)
export const solid = (shown: Shown[]) => shown.filter(({ file, state }) => state === 'checked' && file.open === 0).sort((a, b) => b.file.checks - a.file.checks || b.file.lines - a.file.lines)
export const solid_words = ({ file }: Shown, now: number) => `Read ${file.checks === 1 ? 'once' : `${file.checks} times`}, last ${ago(file.checked_ms, now)}${file.fixed ? `, ${many(file.fixed, 'bug')} fixed` : ''}`

export const shown_of = (facts: Facts, now: number): Shown[] => files_by(facts, now)
export const mood_of = ({ state, file }: Shown): Mood => (is_bad(state) ? 'bad' : file.risk >= 40 ? 'some' : state === 'checked' ? 'good' : 'bare')

export function reasons_of(facts: Facts, { file }: Shown, now: number): { said: string; bugs: { id: number; title: string; severity: Severity }[] } {
  const bugs = bugs_by(facts, now).open.filter((bug) => bug.file === file.path).map((bug) => ({ id: bug.id, title: bug.title, severity: severity_of(bug.severity) }))
  return { bugs, said: bugs.length ? `${many(bugs.length, 'proven bug')} still open` : file.checks ? 'No open bug' : 'Not read yet' }
}
