const paint = { bad: 'var(--color-bug)', some: 'var(--color-bug-low)', bare: 'var(--color-grain)', good: 'var(--color-good)' }
const eyes = {
  bad: { height: '34%', clipPath: 'polygon(0 45%, 100% 0, 100% 100%, 0 100%)' },
  some: { height: '26%', clipPath: 'none' },
  bare: { height: '7%', clipPath: 'none' },
  good: { height: '20%', clipPath: 'polygon(0 0, 100% 0, 100% 100%, 70% 100%, 70% 45%, 30% 45%, 30% 100%, 0 100%)' },
}

export default function Face({
  mood = 'bad',
  size = 36,
  seed = 0,
}: {
  mood?: 'bad' | 'some' | 'bare' | 'good'
  size?: number
  seed?: number
}) {
  const { height, clipPath } = eyes[mood]
  const late = { animationDelay: `${-((seed * 1.37) % 6).toFixed(2)}s` }
  const eye = (side: number) => ({ display: 'block', width: mood === 'good' ? '40%' : '30%', height: '100%', backgroundColor: 'var(--color-ink)', clipPath, transform: `scaleX(${side})` })
  return (
    <span layer-name="Face" data-feels={mood} style={{ display: 'block', position: 'relative', flexShrink: 0, width: size, height: size, backgroundColor: paint[mood], ...late }}>
      <span layer-name="Looks" style={{ display: 'flex', position: 'absolute', justifyContent: 'space-between', left: '20%', top: mood === 'bare' ? '50%' : '34%', width: '60%', height, ...late }}>
        <span style={eye(1)} />
        <span style={eye(-1)} />
      </span>
    </span>
  )
}
