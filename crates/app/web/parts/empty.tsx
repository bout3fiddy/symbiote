import Words from './words'

export default function Empty({
  title = 'No file is being worked on',
  body = 'The next one shows here as soon as it starts.',
}: {
  title?: string
  body?: string
}) {
  return (
    <div layer-name="Empty" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-xs)', padding: 'var(--spacing-m)', border: 'var(--spacing-hair) solid var(--color-line)', borderRadius: 'var(--radius-plate)' }}>
      <Words firm>{title}</Words>
      <Words kind="small" tone="quiet">{body}</Words>
    </div>
  )
}
