export type Place = [project: string, view: string, rest: string, inside: string]

const moved = new Set(['code', 'performance'])

export function place_of(hash: string): Place {
  const [, project = '', view = '', rest = '', ...inside] = hash.split('/')
  try {
    if (moved.has(view)) return [decodeURIComponent(project), 'home', '', view === 'code' && rest ? `area:${decodeURIComponent(rest)}` : '']
    if (view === 'rules') return [decodeURIComponent(project), 'invariants', decodeURIComponent(rest), decodeURIComponent(inside.join('/'))]
    return [decodeURIComponent(project), view || 'now', decodeURIComponent(rest), decodeURIComponent(inside.join('/'))]
  } catch {
    return ['', 'now', '', '']
  }
}

export const project_of = ([asked]: Place, names: string[]) => asked || (names.length === 1 ? names[0]! : '')
export const is_light = (at: Place, names: string[]) => project_of(at, names) !== '' && at[1] === 'now' && !at[2]

export function whole_of(at: Place, names: string[], is_large: boolean): string[] {
  const [asked, , , inside] = at
  const project = project_of(at, names)
  if (!project) return names
  const needs_all = !is_light(at, names) || (inside !== '' && !inside.startsWith('run:')) || (asked !== '' && is_large)
  return needs_all && names.includes(project) ? [project] : []
}
