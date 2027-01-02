let project = ''

export const enter = (name: string) => {
  project = name
}
export const entered = () => project
export const root_of = (name: string) => `#/${encodeURIComponent(name)}`
export const to_view = (view: string) => `${root_of(project)}/${view}`
export const to_file = (path: string) => to_view(`file/${encodeURIComponent(path)}`)
export const to_bug = (id: number) => to_view(`bug/${id}`)
export const to_invariant = (id: number) => to_view(`invariant/${id}`)
export const to_run = (id: number) => to_view(`run/${id}`)
export const to_area = (view: string, area: string) => to_view(area ? `${view}/${encodeURIComponent(area)}` : view)
export type Inside = 'area' | 'file' | 'bug' | 'rule' | 'book' | 'run' | 'fn' | 'more'
export const fn_token = (path: string, fn: { name: string; line: number }) => `${fn.line}:${fn.name}:${path}`
const spot = () => location.hash.split('/').slice(1, 4)
export const to_inside = (kind: Inside, id: string | number) => {
  const [name = '', view = '', rest = ''] = spot()
  return `#/${name || encodeURIComponent(project)}/${view}/${rest}/${encodeURIComponent(`${kind}:${id}`)}`
}
export const to_outside = () => {
  const [name = '', view = '', rest = ''] = spot()
  return `#/${[name || encodeURIComponent(project), view, rest].filter(Boolean).join('/')}`
}
export const api = (path: string, asked: string) => `/api/${path}?project=${encodeURIComponent(project)}&${asked}`
