import Words from './words'

const paint = {
  open: 'var(--color-bug)',
  ready: 'var(--color-good-text)',
  fixed: 'var(--color-good-text)',
  working: 'var(--color-work)',
  checked: 'var(--color-good)',
  bare: 'var(--color-pipe)',
  quiet: 'var(--color-pipe)',
}

export default function State({
  kind = 'open',
  word = '',
}: {
  kind?: 'open' | 'ready' | 'fixed' | 'working' | 'checked' | 'bare' | 'quiet'
  word?: string
}) {
  const said = { open: 'Open bug', ready: 'Fix ready', fixed: 'Fixed', working: 'Being worked on', checked: 'Checked', bare: 'Not checked yet', quiet: 'Dismissed' }[kind]
  const shape = {
    open: 'M0 0H12V12H0Z',
    ready: 'M0 0H12V12H0ZM2.5 2.5V9.5H9.5V2.5Z',
    fixed: 'M0 0H12V12H0Z',
    working: 'M0 0H12V12H0Z',
    checked: 'M0 0H12V12H0Z',
    bare: 'M0 0H3V3H0ZM6 0H9V3H6ZM3 3H6V6H3ZM9 3H12V6H9ZM0 6H3V9H0ZM6 6H9V9H6ZM3 9H6V12H3ZM9 9H12V12H9Z',
    quiet: 'M0 4.5H12V7.5H0Z',
  }[kind]
  return (
    <span layer-name="State" style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--spacing-s)', flexShrink: 0 }}>
      <svg layer-name="Mark" width="12" height="12" viewBox="0 0 12 12" style={{ flexShrink: 0 }}>
        <path d={shape} style={{ fillRule: 'evenodd', fill: paint[kind] }} />
      </svg>
      <Words kind="small" firm>{word || said}</Words>
    </span>
  )
}
