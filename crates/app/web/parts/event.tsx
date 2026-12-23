import Words from './words'

const paint: Record<string, string> = {
  breach: 'var(--color-breach)',
  sealed: 'var(--color-sealed)',
  core: 'var(--color-core)',
  'hull-dim': 'var(--color-hull-dim)',
}

export default function Event({
  title = 'A new test failed 3 out of 3 times, which proves the bug',
  body = 'The upload wrote over a newer picture with the same size.',
  when = '14:02',
  took = '48 s',
  tone = 'breach',
  last = false,
}: {
  title?: string
  body?: string
  when?: string
  took?: string
  tone?: 'breach' | 'sealed' | 'core' | 'hull-dim'
  last?: boolean
}) {
  return (
    <div layer-name="Event" style={{ display: 'flex', gap: 'var(--spacing-m)', width: '100%' }}>
      <div layer-name="Rail" style={{ display: 'flex', flexDirection: 'column', alignItems: 'center', width: 14, flexShrink: 0 }}>
        <svg width="14" height="22" viewBox="0 0 14 22" style={{ flexShrink: 0 }}>
          <path d="M4 5H10L13 8V14L10 17H4L1 14V8Z" style={{ fill: 'var(--color-armour)', stroke: 'var(--color-rim)', strokeWidth: 1 }} />
          <path d="M5 9H9V13H5Z" style={{ fill: paint[tone] }} />
        </svg>
        {!last && <div style={{ width: 1, flex: '1 1 0', backgroundColor: 'var(--color-seam)' }} />}
      </div>
      <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-xs)', flex: '1 1 0', minWidth: 0, paddingBottom: last ? 0 : 'var(--spacing-m)' }}>
        <Words firm>{title}</Words>
        {body !== '' && <Words kind="small" tone="quiet">{body}</Words>}
      </div>
      <div style={{ display: 'flex', flexDirection: 'column', alignItems: 'flex-end', flexShrink: 0 }}>
        <Words kind="small" tone="quiet">{when}</Words>
        <Words kind="small" tone="quiet">{took}</Words>
      </div>
    </div>
  )
}
