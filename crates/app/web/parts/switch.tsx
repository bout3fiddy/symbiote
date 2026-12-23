import Words from './words'

export default function Switch({
  name = 'harbour',
  href = '',
}: {
  name?: string
  href?: string
}) {
  return (
    <a layer-name="Switch" {...(href ? { href, title: 'All projects' } : {})} style={{ display: 'flex', alignItems: 'center', gap: 'var(--spacing-s)', minWidth: 0, minHeight: 'var(--spacing-target)', boxSizing: 'border-box', paddingLeft: 'var(--spacing-m)', borderLeft: 'var(--spacing-hair) solid var(--color-line)', color: 'inherit', textDecoration: 'none' }}>
      <Words firm cut>{name}</Words>
      <svg layer-name="Change project" width="10" height="14" viewBox="0 0 10 14" style={{ flexShrink: 0 }}>
        <path d="M1.5 5L5 1.5L8.5 5M1.5 9L5 12.5L8.5 9" style={{ fill: 'none', stroke: 'var(--color-ink)', strokeWidth: 1.8 }} />
      </svg>
    </a>
  )
}
