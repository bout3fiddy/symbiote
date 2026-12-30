import type { ComponentChildren } from 'preact'
import { Crowd } from './crew'
import { Agent, Back, Band, Words } from './parts'

export function Head({ title, count = '', note = '', bugs = '', back = '', to = '', live = false, crowd = true, children }: { title: string; count?: string; note?: string; bugs?: string; back?: string; to?: string; live?: boolean; crowd?: boolean; children?: ComponentChildren }) {
  const tone = live ? 'light' : 'ink'
  return (
    <div class="band">
      <Band tone={live ? 'work' : 'stone'}>
        <div class="named">
          <div class="name">
            {back && <Back to={back} href={to} light={live} />}
            <Words kind={title.length > 120 ? 'title' : title.length > (innerWidth < 700 ? 12 : 30) ? 'figure' : 'hero'} tone={tone}>{title}</Words>
            {count && <Words kind="figure" tone="work">{count}</Words>}
            {note && <Words firm tone={live ? 'light' : 'quiet'}>{note}</Words>}
            {bugs && <Words firm tone={live ? 'light' : 'bug'}>{bugs}</Words>}
          </div>
          {children}
          {live ? <span class="face"><Agent size={innerWidth < 700 ? 40 : 168} mood="inside" does="read" /></span> : crowd && <Crowd />}
        </div>
      </Band>
    </div>
  )
}
