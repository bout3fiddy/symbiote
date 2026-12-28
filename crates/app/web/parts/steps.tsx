import Agent from './agent'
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
  const going = states.includes('now')
  const paint: Record<string, string> = { done: going ? 'var(--color-work-soft)' : 'var(--color-good)', now: 'var(--color-work)', fail: 'var(--color-bug)' }
  return (
    <div layer-name="Steps" style={{ display: 'flex', gap: 3, width: '100%' }}>
      {names.map((name, k) => {
        const state = states[k] ?? 'wait'
        return (
          <div key={name} layer-name={name} style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', flex: '1 1 0', minWidth: 0 }}>
            {words && going && <span layer-name="Above" style={{ display: 'flex', alignItems: 'flex-end', height: 26, marginBottom: 'calc(-1 * var(--spacing-s))' }}>{state === 'now' && <Agent size={24} does={name} />}</span>}
            <svg width="100%" style={{ display: 'block', width: '100%', height: words ? 12 : 8 }}>
              <defs>
                <pattern id="steps-grain" width="6" height="6" patternUnits="userSpaceOnUse">
                  <rect width="6" height="6" style={{ fill: 'var(--color-wash)' }} />
                  <path d="M0 0h2v2h-2zM3 3h2v2h-2z" style={{ fill: 'var(--color-grain)' }} />
                </pattern>
              </defs>
              <rect layer-name={state === 'now' ? 'Moving' : 'Bar'} width="100%" height="12" fill={paint[state] ? undefined : 'url(#steps-grain)'} style={{ ...(paint[state] ? { fill: paint[state] } : {}), transition: 'fill var(--time-move)' }} />
            </svg>
            {words && <Words kind="small" firm={state === 'now'} tone={state === 'now' ? 'work' : 'quiet'}>{name}</Words>}
          </div>
        )
      })}
    </div>
  )
}
