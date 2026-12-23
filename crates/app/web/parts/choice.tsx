import Words from './words'

export default function Choice({
  options = ['Open', 'Fix ready', 'Fixed', 'All'],
  hrefs = [],
  value = 'Open',
  counts = [],
}: {
  options?: string[]
  hrefs?: string[]
  value?: string
  counts?: number[]
}) {
  return (
    <nav layer-name="Choice" style={{ display: 'flex', gap: 'var(--spacing-m)', borderBottom: 'var(--spacing-hair) solid var(--color-seam)', overflowX: 'auto' }}>
      {options.map((name, k) => (
        <a
          key={name}
          layer-name={name}
          {...(hrefs[k] ? { href: hrefs[k] } : {})}
          aria-current={name === value ? 'true' : undefined}
          style={{
            display: 'flex',
            alignItems: 'center',
            gap: 'var(--spacing-s)',
            boxSizing: 'border-box',
            minHeight: 'var(--spacing-target)',
            flexShrink: 0,
            textDecoration: 'none',
            boxShadow: name === value ? 'inset 0 -2px 0 var(--color-text)' : 'none',
          }}
        >
          <Words kind="small" firm tone={name === value ? 'text' : 'quiet'}>{name}</Words>
          {counts[k] !== undefined && <Words kind="small" tone="quiet">{String(counts[k])}</Words>}
        </a>
      ))}
    </nav>
  )
}
