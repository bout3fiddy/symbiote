import Words from './words'
import Band from './band'

export default function Stage({
  name = 'Fix',
  means = 'Write the change',
  count = 2,
  follows = false,
}: {
  name?: string
  means?: string
  count?: number
  follows?: boolean
}) {
  const on = count > 0
  const inside = (
    <div layer-name="Said" style={{ display: 'flex', flexDirection: 'column', boxSizing: 'border-box', gap: 2, height: 140, paddingTop: 32, paddingLeft: 14, paddingRight: 'var(--spacing-xs)', borderLeft: `var(--spacing-hair) solid ${follows ? (on ? 'var(--color-work-soft)' : 'var(--color-pipe)') : 'transparent'}` }}>
      <Words kind="hero" tone={on ? 'light' : 'quiet'}>{String(count)}</Words>
      <Words firm tone={on ? 'light' : 'ink'}>{name}</Words>
      <Words kind="small" tone={on ? 'light' : 'quiet'}>{means}</Words>
    </div>
  )
  return (
    <div layer-name="Stage" style={{ display: 'flex', flexDirection: 'column', flex: '1 1 0', minWidth: 0, height: 212 }}>
      {on ? <Band tone="work" pad={false}>{[<div key="a" style={{ display: 'flex', flexDirection: 'column' }}>{inside}</div>]}</Band> : inside}
    </div>
  )
}
