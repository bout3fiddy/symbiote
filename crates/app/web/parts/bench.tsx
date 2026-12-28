import Agent from './agent'
import Words from './words'

type Seat = { id: number; does: string; said: string; href: string }

const sample = (from: number, count: number, does: string, said: string): Seat[] => Array.from({ length: count }, (_, k) => ({ id: from + k, does, said, href: '' }))

export default function Bench({
  groups = [
    { name: 'Reading documents', seats: sample(1, 2, 'read', 'Reading architecture.md') },
    { name: 'Writing rules down', seats: sample(11, 6, 'prove', 'A request is answered once, also after a restart') },
    { name: 'Finding files', seats: [] },
  ],
  small = false,
  most = 4,
}: {
  groups?: { name: string; seats: { id: number; does: string; said: string; href: string }[] }[]
  small?: boolean
  most?: number
}) {
  const size = 22
  return (
    <div layer-name="Bench" style={{ display: 'flex', flexWrap: 'wrap', width: '100%', boxSizing: 'border-box', border: 'var(--spacing-hair) solid var(--color-line)', backgroundColor: 'var(--color-sheet)' }}>
      {groups.map(({ name, seats }, k) => (
        <div key={name} layer-name={name} style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', flex: small ? '1 1 100%' : '1 1 180px', minWidth: 0, boxSizing: 'border-box', padding: small ? 'var(--spacing-s)' : '10px', borderTop: small && k > 0 ? 'var(--spacing-hair) solid var(--color-line)' : 'none', borderLeft: k === 0 || small ? 'none' : 'var(--spacing-hair) solid var(--color-line)' }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', gap: 'var(--spacing-s)' }}>
            <Words kind="small" firm>{name}</Words>
            <Words kind="small" firm tone={seats.length ? 'work' : 'quiet'}>{String(seats.length)}</Words>
          </div>
          <div layer-name="Seats" style={{ display: 'flex', flexDirection: 'column', gap: 6, minHeight: small ? 0 : most * (size + 6) - 6 }}>
            {seats.slice(0, most).map(({ id, does, said, href }) => <a key={id} {...(href ? { href } : {})} title={said} style={{ display: 'flex', alignItems: 'center', gap: 'var(--spacing-m)', minWidth: 0, color: 'inherit', textDecoration: 'none' }}><Agent size={size} does={does} seed={id} /><Words kind="small" cut>{said}</Words></a>)}
            {seats.length > most && <div layer-name="Rest" style={{ display: 'flex', flexWrap: 'wrap', gap: '6px 14px' }}>{seats.slice(most).map(({ id, does, said, href }) => <a key={id} {...(href ? { href } : {})} title={said} aria-label={said} style={{ display: 'flex' }}><Agent size={size} does={does} seed={id} /></a>)}</div>}
            {seats.length === 0 && !small && <Words kind="small" tone="quiet">Nobody here right now</Words>}
          </div>
        </div>
      ))}
    </div>
  )
}
