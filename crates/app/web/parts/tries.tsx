import Words from './words'

const paint = { bug: 'var(--color-bug)', dim: 'var(--color-pipe)', good: 'var(--color-good)' }

export default function Tries({
  tries = [{ name: 'Failed', tone: 'bug' }, { name: 'No result', tone: 'dim' }, { name: 'Failed', tone: 'bug' }, { name: 'Failed', tone: 'bug' }],
}: {
  tries?: { name: string; tone: 'bug' | 'dim' | 'good' }[]
}) {
  return (
    <div layer-name="Tries" style={{ display: 'flex', gap: 3, width: '100%' }}>
      {tries.map((each, k) => (
        <div key={k} layer-name={each.name} style={{ display: 'flex', flexDirection: 'column', gap: 6, flex: '1 1 0', minWidth: 0 }}>
          <div style={{ height: 28, backgroundColor: paint[each.tone] }} />
          <Words kind="small" tone="quiet">{each.name}</Words>
        </div>
      ))}
    </div>
  )
}
