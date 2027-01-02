import { root_of } from './links'

export type Place = [project: string, view: string, rest: string, inside: string, is_picked: boolean]
type Tab = 'Home' | 'Now' | 'Invariants' | 'Bugs'

export const tab_of: Record<string, Tab> = { home: 'Home', now: 'Now', file: 'Home', invariants: 'Invariants', invariant: 'Invariants', bugs: 'Bugs', bug: 'Bugs', run: 'Now' }
const moved = new Set(['code', 'performance'])

export function place_of(hash: string): Place {
  const [, project = '', view = '', rest = '', ...inside] = hash.split('/')
  const is_picked = view !== ''
  try {
    if (moved.has(view)) return [decodeURIComponent(project), 'home', '', view === 'code' && rest ? `area:${decodeURIComponent(rest)}` : '', is_picked]
    if (view === 'rules') return [decodeURIComponent(project), 'invariants', decodeURIComponent(rest), decodeURIComponent(inside.join('/')), is_picked]
    return [decodeURIComponent(project), view || 'now', decodeURIComponent(rest), decodeURIComponent(inside.join('/')), is_picked]
  } catch {
    return ['', 'now', '', '', false]
  }
}

export function moved_to(hash: string, names: string[]): string {
  const [asked] = place_of(hash)
  const is_page = Object.hasOwn(tab_of, asked) || moved.has(asked)
  if (!is_page || names.length === 0 || names.includes(asked)) return ''
  const root = root_of(names[0]!)
  const to = `${root}${hash.slice(1)}`
  const [, , , inside] = place_of(to)
  return moved.has(asked) ? `${root}/home${inside && `//${encodeURIComponent(inside)}`}` : to
}

export const project_of = ([asked]: Place, names: string[]) => asked || (names.length === 1 ? names[0]! : '')
export const is_light = (at: Place, names: string[]) => project_of(at, names) !== '' && at[1] === 'now' && !at[2]

export function whole_of(at: Place, names: string[], is_large: boolean): string[] {
  const [, , , inside, is_picked] = at
  const project = project_of(at, names)
  if (!project) return names
  const needs_all = !is_light(at, names) || (inside !== '' && !inside.startsWith('run:')) || (is_picked && is_large)
  return needs_all && names.includes(project) ? [project] : []
}
