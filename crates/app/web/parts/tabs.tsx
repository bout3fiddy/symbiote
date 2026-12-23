import Words from './words'

const icons = {
  Home: 'M3 11L12 4L21 11V20H3ZM9.5 20V14H14.5V20',
  Now: 'M3 4H11V11H3ZM13 4H21V11H13ZM3 14H21V20H3Z',
  Code: 'M8 6L3 12L8 18M16 6L21 12L16 18',
  Bugs: 'M12 3.5L21.5 20H2.5ZM12 10V14.5M12 17V17.6',
  Performance: 'M3 20V13H7V20M10 20V4H14V20M17 20V9H21V20M2 20H22',
}

export default function Tabs({
  view = 'Home',
  place = 'bottom',
  root = '#',
}: {
  view?: 'Home' | 'Now' | 'Code' | 'Bugs' | 'Performance'
  place?: 'bottom' | 'top'
  root?: string
}) {
  const low = place === 'bottom'
  const names = ['Home', 'Now', 'Code', 'Bugs', 'Performance'] as const
  return (
    <nav layer-name="Tabs" style={{ display: 'flex', width: low ? '100%' : 'auto', height: 'var(--spacing-bar)', backgroundColor: low ? 'var(--color-sheet)' : 'transparent', borderTop: low ? 'var(--spacing-hair) solid var(--color-line)' : 'none', boxSizing: 'border-box' }}>
      {names.filter((name) => !low || name !== 'Performance').map((name) => {
        const on = name === view
        return (
          <a
            key={name}
            layer-name={name}
            href={`${root}/${name.toLowerCase()}`}
            data-press=""
            aria-current={on ? 'page' : undefined}
            style={{
              display: 'flex',
              flexDirection: low ? 'column' : 'row',
              alignItems: 'center',
              justifyContent: 'center',
              gap: low ? 'var(--spacing-xs)' : 'var(--spacing-s)',
              flex: low ? '1 1 0' : '0 0 auto',
              paddingLeft: low ? 0 : 'var(--spacing-m)',
              paddingRight: low ? 0 : 'var(--spacing-m)',
              textDecoration: 'none',
              boxShadow: on ? (low ? 'inset 0 3px 0 var(--color-ink)' : 'inset 0 -3px 0 var(--color-ink)') : 'none',
              transition: 'box-shadow var(--time-quick)',
            }}
          >
            <svg layer-name="Icon" width="20" height="20" viewBox="0 0 24 24" style={{ flexShrink: 0 }}>
              <path d={icons[name]} style={{ fill: 'none', stroke: on ? 'var(--color-ink)' : 'var(--color-quiet)', strokeWidth: 1.8, strokeLinejoin: 'miter', strokeLinecap: 'square' }} />
            </svg>
            <Words kind="small" firm tone={on ? 'ink' : 'quiet'}>{name}</Words>
          </a>
        )
      })}
    </nav>
  )
}
