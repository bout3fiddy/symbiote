import Words from './words'

const icons = {
  Now: 'M3 12L8 5H21L17 12L21 19H8ZM8 12H14',
  Code: 'M3 4H11V11H3ZM13 4H21V8H13ZM13 10H21V20H13ZM3 13H11V20H3Z',
  Bugs: 'M12 3.5L21.5 20H2.5ZM12 10V14.5M12 17V17.6',
  Performance: 'M3 20V13H7V20M10 20V4H14V20M17 20V9H21V20M2 20H22',
}

export default function Tabs({
  view = 'Now',
  place = 'bottom',
}: {
  view?: 'Now' | 'Code' | 'Bugs' | 'Performance'
  place?: 'bottom' | 'top'
}) {
  const low = place === 'bottom'
  return (
    <nav layer-name="Tabs" style={{ display: 'flex', width: low ? '100%' : 'auto', height: 'var(--spacing-bar)', backgroundColor: low ? 'var(--color-dock)' : 'transparent' }}>
      {(['Now', 'Code', 'Bugs', 'Performance'] as const).map((name) => {
        const on = name === view
        return (
          <a
            key={name}
            layer-name={name}
            href={`#/${name.toLowerCase()}`}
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
              boxShadow: on ? (low ? 'inset 0 2px 0 var(--color-text)' : 'inset 0 -2px 0 var(--color-text)') : 'none',
              transition: 'box-shadow var(--time-quick)',
            }}
          >
            <svg layer-name="Icon" width="20" height="20" viewBox="0 0 24 24" style={{ flexShrink: 0 }}>
              <path d={icons[name]} style={{ fill: 'none', stroke: on ? 'var(--color-text)' : 'var(--color-quiet)', strokeWidth: 1.8, strokeLinejoin: 'round', strokeLinecap: 'round' }} />
            </svg>
            <Words kind="small" firm tone={on ? 'text' : 'quiet'}>{name}</Words>
          </a>
        )
      })}
    </nav>
  )
}
