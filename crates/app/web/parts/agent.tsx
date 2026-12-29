import Gear from './gear'

export default function Agent({
  size = 26,
  mood = 'awake',
  does = '',
  wears = '',
  seed = 0,
}: {
  size?: number
  mood?: 'awake' | 'asleep' | 'inside'
  does?: string
  wears?: string
  seed?: number
}) {
  const job = does.toLowerCase() === 'repair' ? 'fix' : does.toLowerCase()
  const late = { animationDelay: `${-((seed * 1.37) % 6).toFixed(2)}s` }
  const paint = { awake: 'var(--color-work)', asleep: 'var(--color-pipe)', inside: 'transparent' }[mood]
  const shut = mood === 'asleep'
  const eye = { display: 'block', width: '28%', height: shut ? '22%' : '100%', backgroundColor: 'var(--color-sheet)', ...late }
  return (
    <span layer-name="Agent" data-mood={mood} data-does={job} style={{ display: 'block', position: 'relative', flexShrink: 0, width: size, height: size, backgroundColor: paint, ...late }}>
      {mood !== 'asleep' && <Gear does={job} wears={wears.toLowerCase() === 'repair' ? 'fix' : wears.toLowerCase()} seed={seed} most={size >= 22} />}
      <span layer-name="Eyes" style={{ display: 'flex', position: 'absolute', justifyContent: 'space-between', alignItems: 'flex-end', left: '23%', top: '32%', width: '54%', height: '25%', ...late }}>
        <span layer-name="Eye" style={eye} />
        <span layer-name="Eye" style={eye} />
      </span>
    </span>
  )
}
