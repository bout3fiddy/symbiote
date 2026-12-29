import Agent from './agent'
import Words from './words'

export default function Empty({
  title = 'No file is being worked on',
  body = 'The next one shows here as soon as it starts.',
  mood = '',
}: {
  title?: string
  body?: string
  mood?: '' | 'awake' | 'asleep'
}) {
  return (
    <div layer-name="Empty" style={{ display: 'flex', alignItems: 'center', gap: 'var(--spacing-m)', padding: 'var(--spacing-m)', border: 'var(--spacing-hair) solid var(--color-line)', borderRadius: 'var(--radius-plate)' }}>
      {mood !== '' && <Agent size={36} mood={mood} />}
      <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-xs)', minWidth: 0 }}>
        <Words firm>{title}</Words>
        {body !== '' && <Words kind="small" tone="quiet">{body}</Words>}
      </div>
    </div>
  )
}
