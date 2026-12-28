import Area from './area'
import Face from './face'
import Figure from './figure'
import State from './state'
import Words from './words'

export default function Project({
  name = 'harbour',
  kind = 'working',
  word = 'Working',
  note = 'Testing a fix in sync_queue.ts',
  mood = 'bad',
  first = false,
  figures = [{ value: '5', label: 'Proven bugs open' }, { value: '9', label: 'Not yet proven' }, { value: '61%', label: 'Read since last change' }],
  needs = ['4 fixes wait for approval'],
  href = '',
  children = [<Area key="a" named={false} name="harbour" bugs={0} wide={480} tall={160} />],
}: {
  name?: string
  kind?: 'open' | 'working' | 'quiet'
  word?: string
  note?: string
  mood?: 'bad' | 'some' | 'bare' | 'good'
  first?: boolean
  figures?: { value: string; label: string }[]
  needs?: string[]
  href?: string
  children?: JSX.Element[]
}) {
  return (
    <a layer-name="Project" {...(href ? { href, 'data-press': '' } : {})} style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'flex-start', rowGap: 'var(--spacing-m)', columnGap: 'var(--spacing-l)', width: '100%', boxSizing: 'border-box', paddingTop: 'var(--spacing-l)', paddingBottom: 'var(--spacing-l)', borderTop: first ? 'none' : 'var(--spacing-hair) solid var(--color-line)', color: 'inherit', textDecoration: 'none' }}>
      <div layer-name="Said" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-l)', flex: '5 1 320px', minWidth: 0 }}>
        <div layer-name="Name" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 'var(--spacing-m)' }}>
            <Face mood={mood} size={44} />
            <Words kind="figure">{name}</Words>
          </div>
          <div style={{ display: 'flex', flexWrap: 'wrap', gap: 'var(--spacing-s)' }}>
            <State kind={kind} word={word} />
            <Words kind="small" tone="quiet">{note}</Words>
          </div>
        </div>
        <div layer-name="Figures" style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'flex-end', columnGap: 'var(--spacing-l)', rowGap: 'var(--spacing-m)' }}>
          {figures.map((each, k) => <Figure key={each.label} hero={k === 0} value={each.value} label={each.label} />)}
        </div>
        {needs.length > 0 && <div layer-name="Waiting" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-xs)' }}>{needs.map((need) => <Words key={need} kind="small" firm>{need}</Words>)}</div>}
      </div>
      <div layer-name="Files" style={{ display: 'flex', flexDirection: 'column', flex: '7 1 320px', minWidth: 0 }}>{children}</div>
    </a>
  )
}
