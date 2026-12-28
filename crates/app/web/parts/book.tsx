import Words from './words'
import State from './state'

const paint: Record<string, string> = { open: 'var(--color-bug)', working: 'var(--color-work-soft)', checked: 'var(--color-good)', fixed: 'var(--color-good-text)' }
const backs: Record<string, string> = { critical: 'var(--color-ink)', high: 'var(--color-iron)', medium: 'var(--color-pipe)', low: 'var(--color-stone)' }
const grain = { backgroundColor: 'var(--color-wash)', backgroundImage: 'conic-gradient(var(--color-grain) 25%, transparent 0 50%, var(--color-grain) 0 75%, transparent 0)', backgroundSize: '6px 6px' }
const page_rules = 12
const pages_most = 5

export default function Book({
  title = 'Saved means saved',
  said = 'What the reader saves is still there tomorrow',
  harm = 'critical',
  promise = 'open',
  rules = ['open', 'open', 'fixed', 'working', ...Array.from({ length: 21 }, () => 'bare')],
  counts = [{ value: '25', label: 'rules' }, { value: '14', label: 'looks' }],
  broken = 2,
  href = '',
}: {
  title?: string
  said?: string
  harm?: string
  promise?: string
  rules?: string[]
  counts?: { value: string; label: string }[]
  broken?: number
  href?: string
}) {
  const pages = Math.min(pages_most, Math.ceil(rules.length / page_rules))
  return (
    <a layer-name="Book" data-book="" {...(href ? { href, 'data-press': '' } : {})} style={{ display: 'flex', flexDirection: 'column', width: '100%', minWidth: 0, color: 'inherit', textDecoration: 'none' }}>
      <div layer-name="Cover" style={{ display: 'flex', flexGrow: 1, minHeight: 212, backgroundColor: 'var(--color-sheet)', borderTop: '2px solid var(--color-ink)', borderRight: '2px solid var(--color-ink)', borderBottom: '2px solid var(--color-ink)' }}>
        <div layer-name="Back" style={{ width: 18, flexShrink: 0, boxSizing: 'border-box', backgroundColor: backs[harm] ?? backs.low, borderLeft: '2px solid var(--color-ink)', borderRight: '2px solid var(--color-ink)' }} />
        <div layer-name="Front" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-m)', flex: '1 1 0', minWidth: 0, padding: 'var(--spacing-m)' }}>
          <div layer-name="Title" style={{ display: '-webkit-box', WebkitBoxOrient: 'vertical', WebkitLineClamp: 5, overflow: 'hidden' }}><Words firm>{title}</Words></div>
          {said !== '' && <div layer-name="Said" style={{ display: '-webkit-box', WebkitBoxOrient: 'vertical', WebkitLineClamp: 4, overflow: 'hidden', marginTop: 'calc(-1 * var(--spacing-s))' }}><Words kind="small" tone="quiet">{said}</Words></div>}
          <div layer-name="Rules" style={{ display: 'flex', flexWrap: 'wrap', alignContent: 'flex-end', gap: 2, flexGrow: 1 }}>
            <span layer-name="Promise" data-state={promise} style={{ width: 40, height: 12, ...(paint[promise] ? { backgroundColor: paint[promise] } : grain) }} />
            {rules.map((state, k) => <span key={k} layer-name="Rule" data-state={state} style={{ width: 12, height: 12, ...(paint[state] ? { backgroundColor: paint[state] } : grain) }} />)}
          </div>
          <div layer-name="Counts" style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'center', justifyContent: 'space-between', columnGap: 'var(--spacing-m)', rowGap: 'var(--spacing-xs)' }}>
            <span style={{ display: 'flex', columnGap: 12 }}>{counts.map(({ value, label }) => <span key={label} style={{ display: 'flex', columnGap: 'var(--spacing-xs)' }}><Words kind="small" firm>{value}</Words><Words kind="small" tone="quiet">{label}</Words></span>)}</span>
            {broken > 0 && <State kind="open" word={broken === 1 ? '1 bug' : `${broken} bugs`} />}
          </div>
        </div>
      </div>
      <div layer-name="Pages" style={{ display: 'flex', flexDirection: 'column', height: 4 * pages_most }}>
        {Array.from({ length: pages }, (_, k) => <div key={k} style={{ boxSizing: 'border-box', height: 4, marginLeft: 2, marginRight: 4, backgroundColor: 'var(--color-sheet)', borderLeft: '2px solid var(--color-ink)', borderRight: 'var(--spacing-hair) solid var(--color-pipe)', borderBottom: k === pages - 1 ? '2px solid var(--color-ink)' : 'var(--spacing-hair) solid var(--color-pipe)' }} />)}
      </div>
    </a>
  )
}
