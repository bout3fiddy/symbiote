import Words from './words'

export default function Steps({
  names = ['Read', 'Prove', 'Check', 'Fix', 'Test', 'Review', 'Merge'],
  states = ['done', 'done', 'done', 'now', 'wait', 'wait', 'wait'],
  words = true,
}: {
  names?: string[]
  states?: string[]
  words?: boolean
}) {
  const plate = (state: string) =>
    ({ done: 'var(--color-hull)', now: 'var(--color-core)', fail: 'var(--color-breach)' })[state] ?? 'var(--color-deck)'
  return (
    <div layer-name="Steps" style={{ display: 'flex', gap: 'var(--spacing-xs)', width: '100%' }}>
      {names.map((name, k) => (
        <div key={name} layer-name={name} style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', flex: '1 1 0', minWidth: 0 }}>
          <svg viewBox="0 0 60 14" preserveAspectRatio="none" style={{ display: 'block', width: '100%', height: 14 }}>
            <style>{'@keyframes steps-breath{0%,100%{opacity:1}50%{opacity:.82}}@media(prefers-reduced-motion:reduce){.steps-live{animation:none!important}}'}</style>
            <path className={states[k] === 'now' ? 'steps-live' : ''} d="M0 0H54L60 7L54 14H0L6 7Z" style={{ fill: plate(states[k] ?? 'wait'), transition: 'fill var(--time-move)', animation: states[k] === 'now' ? 'steps-breath var(--time-breath) ease-in-out infinite' : 'none' }} />
          </svg>
          {words && <Words kind="small" firm={states[k] === 'now'} tone={states[k] === 'now' ? 'text' : 'quiet'}>{name}</Words>}
        </div>
      ))}
    </div>
  )
}
