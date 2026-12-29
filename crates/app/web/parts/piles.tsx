import Agent from './agent'
import Words from './words'

const paint: Record<string, string> = {
  critical: 'var(--color-bug-deep)',
  high: 'var(--color-bug-text)',
  medium: 'var(--color-bug)',
  low: 'var(--color-bug-low)',
  unrated: 'var(--color-pipe)',
}
const grain = 'conic-gradient(var(--color-bug) 25%, transparent 0 50%, var(--color-bug) 0 75%, transparent 0)'
const sizes = [15, 12, 9, 6, 3]
const tallest = 72
const between = 3
const rest = 14

export default function Piles({
  piles = [
    { name: 'Resting', note: 'Next in 3 h', bugs: ['critical', 'high', 'high', 'medium', 'medium', 'low'], apart: true },
    { name: 'Read', note: 'Up to 24 h', bugs: ['claimed', 'claimed', 'claimed', 'claimed'] },
    { name: 'Prove', note: 'Up to 37 h', bugs: ['high', 'medium', 'claimed', 'claimed', 'claimed', 'claimed', 'claimed', 'claimed', 'claimed'] },
    { name: 'Check', bugs: [] },
    { name: 'Fix', note: 'Up to 2 h', bugs: ['high now', 'high', 'medium now', 'medium'] },
    { name: 'Test', bugs: [] },
    { name: 'Review', note: 'Up to 1 h', bugs: ['medium now', 'medium', 'medium'] },
    { name: 'Merge', note: '12 min', bugs: ['medium'] },
  ],
  chosen = '',
  wide = 1132,
}: {
  piles?: { name: string; bugs: string[]; note?: string; href?: string; apart?: boolean }[]
  chosen?: string
  wide?: number
}) {
  const narrow = wide < 700
  const across = narrow ? Math.ceil(piles.length / 2) : piles.length
  const gaps = narrow ? 0 : 32 * piles.filter((pile) => pile.apart).length
  const cell = Math.floor((wide - gaps) / across)
  const stacked = cell < 110
  const most = Math.max(1, ...piles.map((pile) => pile.bugs.length))
  const row = (size: number) => Math.max(1, Math.floor((cell - rest + between) / (size + between)))
  const size = sizes.find((each) => Math.ceil(most / row(each)) * (each + between) <= tallest) ?? 3
  return (
    <div layer-name="Piles" style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'flex-end', rowGap: 'var(--spacing-l)', width: wide }}>
      {piles.map(({ name, bugs, note = '', href = '', apart = false }) => [
        <a key={name} layer-name={name} {...(href ? { href, 'data-press': '' } : {})} aria-current={name === chosen ? 'true' : undefined} style={{ display: 'flex', flexDirection: 'column', width: cell, color: 'inherit', textDecoration: 'none' }}>
          <div layer-name="Bugs" style={{ display: 'flex', flexWrap: 'wrap-reverse', gap: between, paddingBottom: between, paddingRight: rest }}>
            {bugs.map((bug, k) => {
              const [kind = '', now = ''] = bug.split(' ')
              const fill = kind === 'claimed' ? { backgroundImage: grain, backgroundSize: '6px 6px' } : { backgroundColor: paint[kind] }
              return <div key={k} style={{ boxSizing: 'border-box', width: size, height: size, border: now ? '2px solid var(--color-work)' : 'none', ...fill }}>{now && size > 9 && <span layer-name="Alive" style={{ display: 'block', margin: -2 }}><Agent size={size} mood="inside" does={name} seed={k} /></span>}</div>
            })}
          </div>
          <div layer-name="Line" style={{ width: apart ? cell - rest : '100%', height: name === chosen ? 3 : 1, backgroundColor: name === chosen ? 'var(--color-ink)' : 'var(--color-line)' }} />
          <div layer-name="Name" style={{ display: 'flex', flexDirection: stacked ? 'column' : 'row', alignItems: stacked ? 'flex-start' : 'baseline', columnGap: 'var(--spacing-s)', paddingTop: name === chosen ? 6 : 8 }}>
            <Words kind="figure" tone={bugs.length ? 'ink' : 'quiet'}>{bugs.length.toLocaleString('en-GB')}</Words>
            <Words kind="small" firm tone={bugs.length ? 'ink' : 'quiet'}>{name}</Words>
          </div>
          {note !== '' && <div layer-name="Note" style={{ display: 'flex', minHeight: 18 }}><Words kind="small" tone="quiet">{note}</Words></div>}
        </a>,
        !narrow && apart && <div key={`${name}, apart`} layer-name="Apart" style={{ width: 32 }} />,
      ])}
    </div>
  )
}
