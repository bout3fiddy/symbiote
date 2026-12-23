import Words from './words'

const paint: Record<string, string> = {
  plain: 'var(--color-iron)',
  dim: 'var(--color-pipe)',
  bare: 'var(--color-grain)',
  bug: 'var(--color-bug)',
  good: 'var(--color-good)',
  work: 'var(--color-work)',
}

export default function Event({
  title = 'A new test failed 3 out of 3 times, which proves the bug',
  body = 'The upload wrote over a newer picture with the same size.',
  children,
  when = '14:02',
  took = '48 s',
  tone = 'bug',
  last = false,
}: {
  title?: string
  body?: string
  children?: JSX.Element
  when?: string
  took?: string
  tone?: 'bug' | 'good' | 'work' | 'dim'
  last?: boolean
}) {
  return (
    <div layer-name="Event" style={{ display: 'flex', gap: 'var(--spacing-m)', width: '100%' }}>
      <div layer-name="Rail" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center', gap: 'var(--spacing-xs)', width: 12, flexShrink: 0, paddingTop: 4 }}>
        <div layer-name="Mark" style={{ width: 12, height: 12, flexShrink: 0, backgroundColor: paint[tone] }} />
        {!last && <div style={{ width: 1, flex: '1 1 0', backgroundColor: 'var(--color-line)' }} />}
      </div>
      <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-xs)', flex: '1 1 0', minWidth: 0, paddingBottom: last ? 0 : 'var(--spacing-m)' }}>
        <Words firm>{title}</Words>
        {body !== '' && <Words kind="small" tone="quiet">{body}</Words>}
        {children}
      </div>
      <div style={{ display: 'flex', flexDirection: 'column', alignItems: 'flex-end', flexShrink: 0 }}>
        <Words kind="small" tone="quiet">{when}</Words>
        <Words kind="small" tone="quiet">{took}</Words>
      </div>
    </div>
  )
}
