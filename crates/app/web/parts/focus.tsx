import Tries from './tries'
import Words from './words'

const paint = { bug: 'var(--color-bug)', good: 'var(--color-good)', plain: 'var(--color-ink)' }

export default function Focus({
  number = 1,
  tone = 'bug',
  title = 'Symbiote cannot fix this bug',
  quote = 'A resumed upload can overwrite a newer picture',
  note = '3 fixes written, none held. $4.55 spent so far.',
  act = 'Read the bug',
  href = '',
  first = false,
  children = [<Tries key="a" />],
}: {
  number?: number
  tone?: 'bug' | 'good' | 'plain'
  title?: string
  quote?: string
  note?: string
  act?: string
  href?: string
  first?: boolean
  children?: JSX.Element[]
}) {
  return (
    <article layer-name="Focus" style={{ display: 'flex', gap: 'var(--spacing-m)', width: '100%', minWidth: 0, boxSizing: 'border-box', paddingTop: 'var(--spacing-l)', paddingBottom: 'var(--spacing-l)', borderTop: first ? 'none' : 'var(--spacing-hair) solid var(--color-line)' }}>
      <div layer-name="Number" style={{ display: 'flex', alignItems: 'center', justifyContent: 'center', width: 28, height: 28, flexShrink: 0, backgroundColor: paint[tone] }}>
        <Words firm tone={tone === 'plain' ? 'light' : 'ink'}>{String(number)}</Words>
      </div>
      <div layer-name="Said and shown" style={{ display: 'flex', flexWrap: 'wrap', rowGap: 'var(--spacing-m)', columnGap: 'var(--spacing-l)', flex: '1 1 0', minWidth: 0 }}>
        <a layer-name="Said" {...(href ? { href } : {})} style={{ display: 'flex', flexDirection: 'column', alignItems: 'flex-start', gap: 6, flex: '6 1 280px', minWidth: 0, color: 'inherit', textDecoration: 'none' }}>
          <Words kind="title">{title}</Words>
          {quote !== '' && <Words firm>{quote}</Words>}
          {note !== '' && <Words tone="quiet">{note}</Words>}
          {act !== '' && (
            <span layer-name="Act" style={{ display: 'flex', alignItems: 'flex-end', minHeight: 32, paddingBottom: 2, borderBottom: '2px solid var(--color-ink)' }}>
              <Words firm>{act}</Words>
            </span>
          )}
        </a>
        <div layer-name="Shown" style={{ display: 'flex', flexDirection: 'column', flex: '5 1 240px', minWidth: 0, paddingTop: 'var(--spacing-xs)' }}>{children}</div>
      </div>
    </article>
  )
}
