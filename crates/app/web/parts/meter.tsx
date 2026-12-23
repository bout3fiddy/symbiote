import Words from './words'

const paint: Record<string, string> = {
  hull: 'var(--color-hull)',
  breach: 'var(--color-breach)',
  sealed: 'var(--color-sealed)',
  core: 'var(--color-core)',
}

export default function Meter({
  label = 'Spent today',
  value = '$29.75 of $72',
  share = 0.41,
  tone = 'hull',
}: {
  label?: string
  value?: string
  share?: number
  tone?: 'hull' | 'breach' | 'sealed' | 'core'
}) {
  return (
    <div layer-name="Meter" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', minWidth: 0 }}>
      <div style={{ display: 'flex', justifyContent: 'space-between', gap: 'var(--spacing-s)' }}>
        <Words kind="small" tone="quiet">{label}</Words>
        <Words kind="small" firm>{value}</Words>
      </div>
      <div layer-name="Track" style={{ display: 'flex', height: 'var(--spacing-s)', backgroundColor: 'var(--color-deck)', borderRadius: 'var(--radius-plate)', overflow: 'hidden' }}>
        <div layer-name="Fill" style={{ width: `${Math.max(0, Math.min(1, share)) * 100}%`, backgroundColor: paint[tone], transition: 'width var(--time-move) var(--ease-move)' }} />
      </div>
    </div>
  )
}
