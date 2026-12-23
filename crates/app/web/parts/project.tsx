import Area from './area'
import Figure from './figure'
import State from './state'
import Words from './words'

export default function Project({
  name = 'harbour',
  kind = 'working',
  word = 'Working',
  note = 'Testing a fix in sync_queue.ts',
  first = false,
  figures = [{ value: '3', label: 'open bugs', tone: 'bug' }, { value: '39', label: 'fixed', tone: 'ink' }, { value: '61%', label: 'checked', tone: 'ink' }],
  needs = ['Symbiote cannot fix this bug: A resumed upload can overwrite a newer picture', '2 busy files nobody has checked'],
  calm = 'Nothing needs you.',
  href = '',
  children = [<Area key="a" named={false} name="harbour" bugs={0} wide={480} tall={160} />],
}: {
  name?: string
  kind?: 'open' | 'working' | 'quiet'
  word?: string
  note?: string
  first?: boolean
  figures?: { value: string; label: string; tone: 'ink' | 'bug' }[]
  needs?: string[]
  calm?: string
  href?: string
  children?: JSX.Element[]
}) {
  return (
    <a layer-name="Project" {...(href ? { href, 'data-press': '' } : {})} style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'flex-start', rowGap: 'var(--spacing-m)', columnGap: 'var(--spacing-l)', width: '100%', boxSizing: 'border-box', paddingTop: 'var(--spacing-l)', paddingBottom: 'var(--spacing-l)', borderTop: first ? 'none' : 'var(--spacing-hair) solid var(--color-line)', color: 'inherit', textDecoration: 'none' }}>
      <div layer-name="Name" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', flex: '3 1 220px', minWidth: 0 }}>
        <Words kind={first ? 'hero' : 'figure'}>{name}</Words>
        <State kind={kind} word={word} />
        <Words kind="small" tone="quiet">{note}</Words>
      </div>
      <div layer-name="Files" style={{ display: 'flex', flexDirection: 'column', flex: '5 1 320px', minWidth: 0 }}>{children}</div>
      <div layer-name="Needs" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-m)', flex: '4 1 300px', minWidth: 0 }}>
        {figures.length > 0 && (
          <div layer-name="Figures" style={{ display: 'flex', gap: 'var(--spacing-l)' }}>
            {figures.map((each) => <Figure key={each.label} value={each.value} label={each.label} tone={each.tone} />)}
          </div>
        )}
        {needs.length === 0 ? <Words kind="small" tone="quiet">{calm}</Words> : (
          <div layer-name="First to look at" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)' }}>
            {needs.map((need, k) => (
              <div key={k} style={{ display: 'flex', gap: 'var(--spacing-s)' }}>
                <span style={{ display: 'flex', width: 12, flexShrink: 0 }}><Words kind="small" firm>{String(k + 1)}</Words></span>
                <Words kind="small">{need}</Words>
              </div>
            ))}
          </div>
        )}
      </div>
    </a>
  )
}
