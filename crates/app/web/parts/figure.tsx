import Words from './words'

export default function Figure({
  value = '51',
  label = 'open bugs',
  tone = 'ink',
  hero = false,
  href = '',
}: {
  value?: string
  label?: string
  tone?: 'ink' | 'quiet' | 'bug' | 'good' | 'work'
  hero?: boolean
  href?: string
}) {
  return (
    <a layer-name="Figure" {...(href ? { href } : {})} style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-xs)', minWidth: 0, color: 'inherit', textDecoration: 'none' }}>
      <Words kind={hero ? 'hero' : 'figure'} tone={tone}>{value}</Words>
      <Words kind="small" tone="quiet">{label}</Words>
    </a>
  )
}
