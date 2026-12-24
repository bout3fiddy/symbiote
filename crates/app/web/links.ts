let project = ''

export const enter = (name: string) => {
  project = name
}
export const root_of = (name: string) => `#/${encodeURIComponent(name)}`
export const to_view = (view: string) => `${root_of(project)}/${view}`
export const to_file = (path: string) => to_view(`file/${encodeURIComponent(path)}`)
export const to_bug = (id: number) => to_view(`bug/${id}`)
export const to_invariant = (id: number) => to_view(`invariant/${id}`)
export const to_run = (id: number) => to_view(`run/${id}`)
export const to_area = (view: string, area: string) => to_view(area ? `${view}/${encodeURIComponent(area)}` : view)
export const api = (path: string, asked: string) => `/api/${path}?project=${encodeURIComponent(project)}&${asked}`
