import Words from './words'

export default function Back({
  to = 'Bugs',
  href = '',
}: {
  to?: string
  href?: string
}) {
  return (
    <a layer-name="Back" {...(href ? { href } : {})} style={{ display: 'inline-flex', alignItems: 'center', alignSelf: 'flex-start', gap: 'var(--spacing-s)', minHeight: 'var(--spacing-target)', textDecoration: 'none' }}>
      <svg width="10" height="14" viewBox="0 0 10 14" style={{ flexShrink: 0 }}>
        <path d="M8 1L2 7L8 13" style={{ fill: 'none', stroke: 'var(--color-quiet)', strokeWidth: 2 }} />
      </svg>
      <Words kind="small" firm tone="quiet">{to}</Words>
    </a>
  )
}
