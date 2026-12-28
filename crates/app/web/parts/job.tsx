import Words from './words'
import Agent from './agent'
import Steps from './steps'

export default function Job({
  file = 'board_events.ts',
  stage = 'Fix',
  time = '3 min',
  states = ['done', 'done', 'done', 'now', 'wait', 'wait', 'wait'],
  href = '',
  seed = 0,
  doing = 'Reading board_events.ts, lines 120 to 180',
}: {
  file?: string
  stage?: string
  time?: string
  states?: string[]
  href?: string
  seed?: number
  doing?: string
}) {
  return (
    <a layer-name="Job" {...(href ? { href, 'data-press': '' } : {})} style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-xs)', paddingTop: 12, paddingBottom: 12, borderTop: 'var(--spacing-hair) solid var(--color-line)', color: 'inherit', textDecoration: 'none' }}>
      <span style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 'var(--spacing-m)' }}>
        <span style={{ display: 'flex', alignItems: 'center', gap: 'var(--spacing-m)', minWidth: 0 }}><Agent size={22} does={stage} seed={seed} /><Words firm cut>{file}</Words></span>
        <span style={{ display: 'flex', flexShrink: 0 }}><Words kind="small" tone="quiet">{time}</Words></span>
      </span>
      <span style={{ display: 'flex', alignItems: 'center', gap: 'var(--spacing-m)' }}>
        <Steps states={states} words={false} />
        <span layer-name="Stage name" style={{ display: 'flex', justifyContent: 'flex-end', width: 52, flexShrink: 0 }}><Words firm tone="work">{stage}</Words></span>
      </span>
      {doing !== '' && <Words kind="small" tone="quiet" cut>{doing}</Words>}
    </a>
  )
}
