export const to_file = (path: string) => `#/file/${encodeURIComponent(path)}`
export const to_bug = (id: number) => `#/bug/${id}`
export const to_run = (id: number) => `#/run/${id}`
export const to_area = (view: string, area: string) => (area ? `#/${view}/${encodeURIComponent(area)}` : `#/${view}`)
