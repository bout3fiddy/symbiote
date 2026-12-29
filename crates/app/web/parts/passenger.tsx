const paint = {
  critical: 'var(--color-bug-deep)',
  high: 'var(--color-bug-text)',
  medium: 'var(--color-bug)',
  low: 'var(--color-bug-low)',
  unrated: 'var(--color-pipe)',
}

export default function Passenger({
  harm = 'medium',
  tired = false,
  size = 14,
  seed = 0,
}: {
  harm?: 'critical' | 'high' | 'medium' | 'low' | 'unrated'
  tired?: boolean
  size?: number
  seed?: number
}) {
  const late = { animationDelay: `${-((seed * 1.37) % 6).toFixed(2)}s` }
  const dark = harm === 'critical' || harm === 'high'
  const eye = { display: 'block', width: '30%', height: tired ? '30%' : '100%', backgroundColor: dark ? 'var(--color-sheet)' : 'var(--color-ink)', ...late }
  const foot = { display: 'block', width: '26%', height: '100%', backgroundColor: paint[harm] }
  return (
    <span layer-name="Passenger" data-tired={tired ? 'true' : 'false'} style={{ display: 'block', position: 'relative', flexShrink: 0, width: size, height: size * 1.2, ...late }}>
      <span layer-name="Body" style={{ display: 'block', position: 'absolute', left: 0, top: 0, width: '100%', height: '84%', backgroundColor: paint[harm], boxShadow: '0 0 0 1px var(--color-paper)' }} />
      <span layer-name="Eyes" style={{ display: 'flex', position: 'absolute', justifyContent: 'space-between', alignItems: 'flex-end', left: '20%', top: '18%', width: '60%', height: '24%', ...late }}>
        <span layer-name="Eye" style={eye} />
        <span layer-name="Eye" style={eye} />
      </span>
      <span layer-name="Feet" style={{ display: 'flex', position: 'absolute', justifyContent: 'space-between', left: '14%', bottom: 0, width: '72%', height: '16%' }}>
        <span style={foot} />
        <span style={foot} />
      </span>
    </span>
  )
}
