import type { Facts } from './facts'
import { action_of, base, is_resting, leads_of, order } from './facts'
import { to_inside } from './links'
import type { BugRow, Run } from './store'

export type Tag = { key: string; name: string; said: string; href: string; leaves_ms: number | null }
export type Chunk = { id: number; run: Run; step: string; is_going: boolean; bugs: BugRow[] }
export type Group = Tag & { chunks: Chunk[]; loose: BugRow[] }

const early = new Set(['hunt', 'prove', 'judge'])
const bare = { said: '', href: '', leaves_ms: null }
export const alone: Tag = { ...bare, key: 'alone', name: 'On their own' }
export const proving: Tag = { ...bare, key: 'proving', name: 'Being proved' }
export const resting: Tag = { ...bare, key: 'resting', name: 'Resting' }

export const folder_of = (files: string[]): string => {
  const [first = [], ...rest] = files.map((file) => file.split('/').slice(0, -1))
  const same = first.findIndex((part, k) => rest.some((other) => other[k] !== part))
  return (same < 0 ? first : first.slice(0, same)).join('/')
}

const by_rule = (rule: number, names: Map<number, string>): Tag => ({ key: `rule ${rule}`, name: names.get(rule) ?? 'Same rule', said: names.get(rule) ?? 'Same rule', href: to_inside('rule', rule), leaves_ms: null })
export const by_file = (file: string): Tag => ({ key: `file ${file}`, name: base(file) || 'No file', said: file, href: file ? to_inside('file', file) : '', leaves_ms: null })
const by_folder = (folder: string): Tag => ({ key: `folder ${folder}`, name: folder ? `${folder}/` : 'Several folders', said: folder ? `${folder}/` : 'Several folders', href: '', leaves_ms: null })

function tag_of(rows: BugRow[], names: Map<number, string>): Tag {
  const files = [...new Set(rows.map(({ file }) => file ?? ''))]
  const [rule] = new Set(rows.map((row) => row.rule))
  if (files.length === 1) return by_file(files[0]!)
  return rule && rows.every((row) => row.rule === rule) ? by_rule(rule, names) : by_folder(folder_of(files))
}

function named(tie: string, key: string | number | null | undefined, rows: BugRow[], names: Map<number, string>): Tag | null {
  if (tie === 'alone') return null
  const files = rows.flatMap(({ file }) => file ?? [])
  if (tie === 'rule' && Number(key)) return by_rule(Number(key), names)
  if (tie === 'file') return by_file(typeof key === 'string' ? key : files[0] ?? '')
  if (tie === 'folder') return by_folder(typeof key === 'string' ? key : folder_of(files))
  return rows.length ? tag_of(rows, names) : null
}

export function tags_of({ yard }: Facts, names: Map<number, string>): Map<number, Tag> {
  const by_id = new Map(yard.rows.map((row) => [row.id, row]))
  const tags = new Map<number, Tag>()
  for (const { tie, rule, leaves_ms, bugs } of yard.piles?.piles ?? []) {
    const tag = named(tie, rule, bugs.flatMap((id) => by_id.get(id) ?? []), names)
    if (tag) for (const id of bugs) tags.set(id, { ...tag, leaves_ms: leaves_ms ?? null })
  }
  return tags
}

export function tag_for(rows: BugRow[], run: Run | undefined, tags: Map<number, Tag>, names: Map<number, string>): Tag | null {
  const known = rows.flatMap(({ id }) => tags.get(id) ?? [])[0]
  return known ?? (run?.pile ? named(run.pile.tie, run.pile.key, rows, names) : rows.length > 1 ? tag_of(rows, names) : null)
}

export function chunk_of(facts: Facts, run: Run, now: number | null): BugRow[] {
  const by_id = new Map(facts.yard.rows.map((row) => [row.id, row]))
  return [run.id, ...(run.with ?? [])].flatMap((id) => by_id.get(facts.yard.runs.get(id)?.row ?? 0) ?? []).filter((row) => now === null || !is_resting(facts, row, now))
}

export function held_of(facts: Facts, row: BugRow | undefined, run: Run, now: number): { chunk: BugRow[]; is_going: boolean; rests: boolean } {
  const rests = is_resting(facts, row, now)
  return { chunk: rests ? [] : chunk_of(facts, run, now), is_going: !rests && facts.yard.active.includes(run.id), rests }
}

export function groups_of(facts: Facts, names: Map<number, string>, now: number): Group[] {
  const { yard } = facts
  const tags = tags_of(facts, names)
  const leads = leads_of(facts)
  const live = new Set(yard.active)
  const open = yard.rows.filter((row) => !row.is_over || row.rests_until_ms)
  const titles = new Map(facts.every.flatMap(({ row, title }) => (row && title ? [[row, title] as const] : [])))
  const by_run = new Map(open.map((row) => [row.run ?? 0, row]))
  const chunks = new Map<number, Chunk>()
  const groups = new Map<string, Group>()
  const group = (tag: Tag) => {
    const own = groups.get(tag.key) ?? { ...tag, chunks: [], loose: [] }
    groups.set(tag.key, own)
    return own
  }
  for (const row of open) {
    if (is_resting(facts, row, now)) {
      const lead = by_run.get(leads.get(row.run ?? 0)?.id ?? -1)
      group(resting).loose.push({ ...row, title: row.title || titles.get(row.id), step: lead?.step ?? row.step })
      continue
    }
    const run = leads.get(row.run ?? 0) ?? yard.runs.get(row.run ?? 0)
    if (run && (live.has(run.id) || leads.has(row.run ?? 0) || run.with?.some((id) => leads.get(id) === run))) {
      const own = chunks.get(run.id) ?? { id: run.id, run, step: live.has(run.id) ? action_of(run) : by_run.get(run.id)?.step ?? action_of(run), is_going: live.has(run.id), bugs: [] }
      if (row.run === run.id) own.bugs.unshift(row)
      else own.bugs.push(row)
      chunks.set(run.id, own)
      continue
    }
    group(tags.get(row.id) ?? (early.has(row.step ?? 'hunt') ? proving : alone)).loose.push(row)
  }
  for (const chunk of chunks.values()) {
    const { run, bugs, step } = chunk
    group(tag_for(bugs, run, tags, names) ?? (early.has(step) || !order.includes(step) ? proving : alone)).chunks.push(chunk)
  }
  const size = ({ chunks, loose }: Group) => loose.length + chunks.reduce((sum, { bugs }) => sum + bugs.length, 0)
  const last = [alone, proving, resting].map(({ key }) => key)
  for (const each of groups.values()) each.chunks.sort((a, b) => order.indexOf(b.step) - order.indexOf(a.step) || a.id - b.id)
  return [...groups.values()].sort((a, b) => last.indexOf(a.key) - last.indexOf(b.key) || size(b) - size(a) || a.key.localeCompare(b.key))
}
