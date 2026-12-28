import Words from './words'

const paint = {
  open: 'var(--color-bug)',
  critical: 'var(--color-bug-deep)',
  high: 'var(--color-bug-text)',
  medium: 'var(--color-bug)',
  low: 'var(--color-bug-low)',
  unrated: 'var(--color-pipe)',
  claimed: 'var(--color-bug)',
  ready: 'var(--color-good-text)',
  fixed: 'var(--color-good-text)',
  working: 'var(--color-work)',
  checked: 'var(--color-good)',
  changed: 'var(--color-good)',
  bare: 'var(--color-pipe)',
  quiet: 'var(--color-pipe)',
}
const names = { open: 'Open bug', critical: 'Critical', high: 'High', medium: 'Medium', low: 'Low', unrated: 'Not rated', claimed: 'Not yet proven', ready: 'Fix ready', fixed: 'Fixed', working: 'Being worked on', checked: 'Checked', changed: 'Changed since read', bare: 'Not checked yet', quiet: 'Dismissed' }
const full = 'M0 0H12V12H0Z'
const grain = 'M0 0H3V3H0ZM6 0H9V3H6ZM3 3H6V6H3ZM9 3H12V6H9ZM0 6H3V9H0ZM6 6H9V9H6ZM3 9H6V12H3ZM9 9H12V12H9Z'
const face = 'M0 0H12V12H0ZM2.5 4V7.5H4.5V4ZM7.5 4V7.5H9.5V4Z'
const shapes: Record<string, string> = { working: face, ready: 'M0 0H12V12H0ZM2.5 2.5V9.5H9.5V2.5Z', claimed: grain, changed: grain, bare: grain, quiet: 'M0 4.5H12V7.5H0Z' }

export default function State({
  kind = 'open',
  word = '',
}: {
  kind?: 'open' | 'critical' | 'high' | 'medium' | 'low' | 'unrated' | 'claimed' | 'ready' | 'fixed' | 'working' | 'checked' | 'changed' | 'bare' | 'quiet'
  word?: string
}) {
  return (
    <span layer-name="State" style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--spacing-s)', flexShrink: 0 }}>
      <svg layer-name="Mark" width="12" height="12" viewBox="0 0 12 12" style={{ flexShrink: 0 }}>
        <path d={shapes[kind] ?? full} style={{ fillRule: 'evenodd', fill: paint[kind] }} />
      </svg>
      <Words kind="small" firm>{word || names[kind]}</Words>
    </span>
  )
}
