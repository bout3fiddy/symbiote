import Agent from './agent'
import Words from './words'

type Seat = { id: number; does: string; said: string; href: string }

const sample = (from: number, count: number, does: string, said: string): Seat[] => Array.from({ length: count }, (_, k) => ({ id: from + k, does, said, href: '' }))

export default function Bench({
  groups = [
    { name: 'Reading documents', seats: sample(1, 2, 'read', 'Reading architecture.md') },
    { name: 'Working out rules', seats: sample(11, 5, 'prove', 'Working out rules') },
    { name: 'Finding files', seats: [] },
  ],
  small = false,
}: {
  groups?: { name: string; seats: { id: number; does: string; said: string; href: string }[] }[]
  small?: boolean
}) {
  const size = small ? 20 : 26
  return (
    <div layer-name="Bench" style={{ display: 'flex', flexWrap: 'wrap', width: '100%', boxSizing: 'border-box', border: 'var(--spacing-hair) solid var(--color-line)', backgroundColor: 'var(--color-sheet)' }}>
      {groups.map(({ name, seats }, k) => (
        <div key={name} layer-name={name} style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-s)', flex: small ? '1 1 100px' : '1 1 180px', minWidth: 0, boxSizing: 'border-box', padding: small ? 'var(--spacing-s)' : '10px', borderLeft: k === 0 ? 'none' : 'var(--spacing-hair) solid var(--color-line)' }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', gap: 'var(--spacing-s)' }}>
            <Words kind="small" firm>{name}</Words>
            <Words kind="small" firm tone={seats.length ? 'work' : 'quiet'}>{String(seats.length)}</Words>
          </div>
          <div layer-name="Seats" style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'flex-end', gap: small ? 4 : 6, minHeight: size }}>
            {seats.map(({ id, does, said, href }) => <a key={id} {...(href ? { href } : {})} title={said} aria-label={said} style={{ display: 'flex' }}><Agent size={size} does={does} seed={id} /></a>)}
          </div>
        </div>
      ))}
    </div>
  )
}
