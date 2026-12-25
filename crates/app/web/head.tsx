import type { ComponentChildren } from 'preact'
import { Back, Band, Words } from './parts'

export function Head({ title, note = '', bugs = '', back = '', to = '', live = false, children }: { title: string; note?: string; bugs?: string; back?: string; to?: string; live?: boolean; children?: ComponentChildren }) {
  const tone = live ? 'light' : 'ink'
  return (
    <div class="band">
      <Band tone={live ? 'work' : 'stone'}>
        <div class="named">
          <div class="name">
            {back && <Back to={back} href={to} light={live} />}
            <Words kind={title.length > 120 ? 'title' : title.length > (innerWidth < 700 ? 12 : 30) ? 'figure' : 'hero'} tone={tone}>{title}</Words>
            {note && <Words firm tone={live ? 'light' : 'quiet'}>{note}</Words>}
            {bugs && <Words firm tone={live ? 'light' : 'bug'}>{bugs}</Words>}
          </div>
          {children}
        </div>
      </Band>
    </div>
  )
}
