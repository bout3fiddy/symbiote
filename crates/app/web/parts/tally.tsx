import State from './state'
import Words from './words'

export default function Tally({
  value = '44',
  name = 'Bugs fixed',
  note = 'in the last day',
  line = 'plain',
  light = false,
  kind = '',
}: {
  value?: string
  name?: string
  note?: string
  line?: 'plain' | 'soft' | 'none'
  light?: boolean
  kind?: '' | 'critical' | 'high' | 'medium' | 'low' | 'unrated'
}) {
  const edge = { plain: 'var(--color-pipe)', soft: 'var(--color-work-soft)', none: 'transparent' }[line]
  return (
    <div layer-name="Tally" style={{ display: 'flex', flexDirection: 'column', flex: '1 1 0', minWidth: 'min-content', boxSizing: 'border-box', gap: 2, height: 140, paddingTop: 32, paddingLeft: 14, paddingRight: 'var(--spacing-s)', borderLeft: `var(--spacing-hair) solid ${edge}` }}>
      <Words kind="hero" tone={light ? 'light' : value === '0' ? 'quiet' : 'ink'}>{value}</Words>
      {kind ? <State kind={kind} word={name} /> : <Words firm tone={light ? 'light' : 'ink'}>{name}</Words>}
      {note !== '' && <Words kind="small" tone={light ? 'light' : 'quiet'}>{note}</Words>}
    </div>
  )
}
