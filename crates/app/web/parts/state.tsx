import Words from './words'

const paint: Record<string, string> = {
  breach: 'var(--color-breach)',
  sealed: 'var(--color-sealed)',
  core: 'var(--color-core)',
  hull: 'var(--color-hull)',
  seam: 'var(--color-seam)',
  'hull-dim': 'var(--color-hull-dim)',
}

export default function State({
  kind = 'open',
  word = '',
}: {
  kind?: 'open' | 'ready' | 'fixed' | 'working' | 'checked' | 'bare' | 'quiet'
  word?: string
}) {
  const said = { open: 'Open', ready: 'Fix ready', fixed: 'Fixed', working: 'Working', checked: 'Checked', bare: 'Never checked', quiet: 'Dismissed' }[kind]
  const tone = { open: 'breach', ready: 'sealed', fixed: 'sealed', working: 'core', checked: 'hull', bare: 'seam', quiet: 'hull-dim' }[kind]
  const paths = {
    open: 'M6 0.8L11.4 10.8H0.6Z',
    ready: 'M1 1H11V11H1ZM3 3V9H9V3Z',
    fixed: 'M1 1H11V11H1Z',
    working: 'M6 0.6A5.4 5.4 0 1 0 6 11.4A5.4 5.4 0 1 0 6 0.6Z',
    checked: 'M1 1H11V11H1Z',
    bare: 'M1 1H11V11H1ZM2.4 2.4V9.6H9.6V2.4Z',
    quiet: 'M1 5H11V7H1Z',
  }
  return (
    <span layer-name="State" style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--spacing-s)', flexShrink: 0 }}>
      <svg layer-name="Mark" width="12" height="12" viewBox="0 0 12 12" style={{ flexShrink: 0 }}>
        <style>{'@keyframes state-breath{0%,100%{opacity:1}50%{opacity:.82}}@media(prefers-reduced-motion:reduce){.state-live{animation:none!important}}'}</style>
        <path className={kind === 'working' ? 'state-live' : ''} d={paths[kind]} style={{ fillRule: 'evenodd', fill: paint[tone], animation: kind === 'working' ? 'state-breath var(--time-breath) ease-in-out infinite' : 'none' }} />
      </svg>
      <Words kind="small" firm>{word || said}</Words>
    </span>
  )
}
