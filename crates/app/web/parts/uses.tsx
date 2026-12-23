import Words from './words'

type Item = { name: string; note: string; state: string; href: string }

const paint: Record<string, string> = { open: 'var(--color-bug)', fixed: 'var(--color-good)', checked: 'var(--color-good)', working: 'var(--color-work)' }
const row = 52

export default function Uses({
  name = 'board_events.ts',
  before = [
    { name: 'board_live.ts', note: 'Chat', state: 'checked', href: '' },
    { name: 'event_stream.ts', note: 'Server', state: 'open', href: '' },
    { name: 'server.ts', note: 'Server', state: 'checked', href: '' },
  ],
  after = [
    { name: 'store.ts', note: 'Scene', state: 'checked', href: '' },
    { name: 'clock.ts', note: 'Scene', state: 'bare', href: '' },
  ],
  stacked = false,
}: {
  name?: string
  before?: { name: string; note: string; state: string; href: string }[]
  after?: { name: string; note: string; state: string; href: string }[]
  stacked?: boolean
}) {
  const tall = Math.max(before.length, after.length, 1) * row
  const line = { fill: 'none', stroke: 'var(--color-pipe)', strokeWidth: 2 }
  const wires = (count: number, out: boolean) => {
    const from = (tall - count * row) / 2 + row / 2
    const ends = Array.from({ length: count }, (_, k) => from + k * row)
    const heads = out ? ends.map((y) => `M32 ${y - 6}V${y + 6}L40 ${y}Z`).join('') : `M32 ${tall / 2 - 6}V${tall / 2 + 6}L40 ${tall / 2}Z`
    const spine = `M20 ${Math.min(tall / 2, ends[0] ?? 0)}V${Math.max(tall / 2, ends.at(-1) ?? 0)}`
    return (
      <svg layer-name="Arrows" width="40" height={tall} viewBox={`0 0 40 ${tall}`} style={{ flexShrink: 0, visibility: count ? 'visible' : 'hidden' }}>
        <path d={`${ends.map((y) => (out ? `M20 ${y}H34` : `M0 ${y}H20`)).join('')}${spine}${out ? `M0 ${tall / 2}H20` : `M20 ${tall / 2}H34`}`} style={line} />
        <path d={heads} style={{ fill: 'var(--color-pipe)' }} />
      </svg>
    )
  }
  const down = (
    <svg layer-name="Arrow" width="16" height="28" viewBox="0 0 16 28" style={{ alignSelf: 'center', flexShrink: 0 }}>
      <path d="M8 0V20" style={line} />
      <path d="M2 18H14L8 26Z" style={{ fill: 'var(--color-pipe)' }} />
    </svg>
  )
  const list = (title: string, items: Item[], none: string) => (
    <div layer-name={title} style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-xs)', flex: stacked ? '0 0 auto' : '1 1 0', minWidth: 0 }}>
      <Words kind="small" tone="quiet">{title}</Words>
      <div style={{ display: 'flex', flexDirection: 'column', justifyContent: 'center', height: stacked ? 'auto' : tall }}>
        {items.map((each) => (
          <a key={each.name + each.note} layer-name={each.name} {...(each.href ? { href: each.href, 'data-press': '' } : {})} style={{ display: 'flex', alignItems: 'center', gap: 'var(--spacing-s)', height: row, minWidth: 0, color: 'inherit', textDecoration: 'none' }}>
            <svg layer-name="State" width="12" height="12" viewBox="0 0 12 12" style={{ flexShrink: 0 }}><path d={paint[each.state] ? 'M0 0H12V12H0Z' : 'M0 0H3V3H0ZM6 0H9V3H6ZM3 3H6V6H3ZM9 3H12V6H9ZM0 6H3V9H0ZM6 6H9V9H6ZM3 9H6V12H3ZM9 9H12V12H9Z'} style={{ fill: paint[each.state] ?? 'var(--color-pipe)' }} /></svg>
            <span style={{ display: 'flex', flexDirection: 'column', minWidth: 0 }}>
              <Words kind="small" firm cut>{each.name}</Words>
              <Words kind="small" tone="quiet" cut>{each.note}</Words>
            </span>
          </a>
        ))}
        {items.length === 0 && <Words kind="small" tone="quiet">{none}</Words>}
      </div>
    </div>
  )
  const middle = (
    <div layer-name="This one" style={{ display: 'flex', alignSelf: stacked ? 'stretch' : 'flex-end', alignItems: 'center', height: stacked ? 'auto' : tall, maxWidth: stacked ? 'none' : '34%', minWidth: 0 }}>
      <div style={{ display: 'flex', boxSizing: 'border-box', width: '100%', minWidth: 0, padding: 'var(--spacing-s) 12px', backgroundColor: 'var(--color-stone)' }}><Words firm>{name}</Words></div>
    </div>
  )
  return (
    <div layer-name="Uses" style={{ display: 'flex', flexDirection: stacked ? 'column' : 'row', alignItems: stacked ? 'stretch' : 'flex-end', gap: stacked ? 'var(--spacing-xs)' : 'var(--spacing-s)', width: '100%', minWidth: 0 }}>
      {list('Used by', before, 'Nothing uses it')}
      {stacked ? down : wires(before.length, false)}
      {middle}
      {stacked ? down : wires(after.length, true)}
      {list('Uses', after, 'It uses nothing else')}
    </div>
  )
}
