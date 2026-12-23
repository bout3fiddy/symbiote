import Words from './words'

const paint = { bug: 'var(--color-bug)', good: 'var(--color-good)', dim: 'var(--color-pipe)' }

export default function Names({
  names = ['A resumed upload can overwrite a newer picture', 'Two edits at once lose the first', 'A closed tab keeps its lock'],
  tone = 'good',
  more = '',
}: {
  names?: string[]
  tone?: 'bug' | 'good' | 'dim'
  more?: string
}) {
  return (
    <div layer-name="Names" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', width: '100%', minWidth: 0 }}>
      {names.map((name, k) => (
        <div key={k} style={{ display: 'flex', alignItems: 'center', gap: 'var(--spacing-s)', minWidth: 0 }}>
          <div style={{ width: 10, height: 10, flexShrink: 0, backgroundColor: paint[tone] }} />
          <Words kind="small" cut>{name}</Words>
        </div>
      ))}
      {more !== '' && <Words kind="small" tone="quiet">{more}</Words>}
    </div>
  )
}
