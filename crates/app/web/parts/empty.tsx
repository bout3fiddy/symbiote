import Words from './words'

export default function Empty({
  title = 'No arm is on the ship',
  body = 'Symbiote is waiting for its next file.',
}: {
  title?: string
  body?: string
}) {
  return (
    <div layer-name="Empty" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-xs)', padding: 'var(--spacing-m)', border: 'var(--spacing-hair) dashed var(--color-seam)', borderRadius: 'var(--radius-plate)' }}>
      <Words firm>{title}</Words>
      <Words kind="small" tone="quiet">{body}</Words>
    </div>
  )
}
