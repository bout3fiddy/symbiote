const ink = 'var(--color-ink)'
const sheet = 'var(--color-sheet)'
const gold = 'var(--color-gear)'
const pipe = 'var(--color-pipe)'
const soft = 'var(--color-work-soft)'

const sparks = (x: number, y: number) => (
  <g layer-name="Sparks" fill={gold}>
    <rect layer-name="Spark" x={x} y={y} width="2" height="2" />
    <rect layer-name="Spark" x={x} y={y} width="1.6" height="1.6" />
    <rect layer-name="Spark" x={x} y={y} width="2" height="2" />
  </g>
)

const glasses = (
  <g layer-name="Glasses" fill="none" stroke={ink} strokeWidth="1.8">
    <rect x="2.6" y="5.6" width="8.6" height="9.6" fill={soft} />
    <rect x="12.8" y="5.6" width="8.6" height="9.6" fill={soft} />
    <path d="M11.2 9.4h1.6M2.6 8.6H0M21.4 8.6H24" />
  </g>
)

const hat = (
  <g layer-name="Hat" fill={gold}>
    <path d="M3.5 1v-3.5h2.4V-5h2.6v-1.8h7V-5h2.6v2.5h2.4V1z" />
    <rect x="1" y="0.6" width="22" height="2.8" />
    <path d="M10.6-6.8h2.8V.6h-2.8zM1 2.6h22v.8H1z" fill={ink} opacity="0.28" />
  </g>
)

const goggles = (
  <g layer-name="Goggles" stroke={ink} strokeWidth="1.8">
    <path d="M0 9.6h24" strokeWidth="3" />
    <rect x="2.6" y="5.4" width="18.8" height="10" fill={gold} />
  </g>
)

const heads = {
  read: glasses,
  write: glasses,
  prove: goggles,
  fix: hat,
  check: null,
  test: <rect x="0" y="2.6" width="24" height="2.8" fill={gold} />,
  review: <g layer-name="Glasses" fill="none" stroke={ink} strokeWidth="1.8"><rect x="12.4" y="5.4" width="9.2" height="10" fill={soft} /><path d="M21 15.4V21" /></g>,
  merge: <path d="M3 2.4V-1.4h2.6v-2h12.8v2H21V0h5v2.4z" fill={gold} />,
}

const hands = {
  read: (
    <g stroke={ink} strokeWidth="1.2">
      <path d="M2 18.4h9.4l.6 1 .6-1H22v7.4H2z" fill={sheet} />
      <path d="M4 20.8h5.6M4 23h5.6M14.4 20.8H20M14.4 23H20" stroke={pipe} />
      <rect layer-name="Page" x="12" y="18.4" width="10" height="7.4" fill={sheet} />
    </g>
  ),
  write: (
    <g>
      <rect x="15" y="15" width="16" height="11" fill={sheet} stroke={ink} strokeWidth="1.2" />
      <path layer-name="Said" d="M17.4 18.4h11" stroke={ink} strokeWidth="1.2" />
      <path layer-name="Said" d="M17.4 20.8h11" stroke={ink} strokeWidth="1.2" />
      <path layer-name="Said" d="M17.4 23.2h7" stroke={ink} strokeWidth="1.2" />
      <g layer-name="Pencil"><path d="M19 18.6l1-3.2 7-7 2.3 2.3-7 7z" fill={gold} stroke={ink} strokeWidth="1" /></g>
    </g>
  ),
  prove: (
    <g>
      <path d="M23.4 11h5.2M24.4 11v4.4L20.6 24h10.8l-3.8-8.6V11" fill={sheet} stroke={ink} strokeWidth="1.4" />
      <path d="M22.7 20h6.6l1.2 3.3h-9z" fill="var(--color-good)" />
      <g fill="var(--color-good)"><rect layer-name="Bubble" x="24.6" y="17" width="1.8" height="1.8" /><rect layer-name="Bubble" x="26.4" y="17" width="1.4" height="1.4" /></g>
    </g>
  ),
  check: (
    <g layer-name="Lens"><path d="M19.6 14.8l5.6 6.4" stroke={ink} strokeWidth="3" /><rect x="10.8" y="4.6" width="11" height="11" fill={soft} fillOpacity="0.55" stroke={ink} strokeWidth="2" /></g>
  ),
  test: (
    <g>
      <path d="M26 8.4v2.4M23.8 8.4h4.4" stroke={ink} strokeWidth="1.8" />
      <rect x="20" y="11" width="12" height="12" fill={sheet} stroke={ink} strokeWidth="1.8" />
      <path layer-name="Hand" d="M26 17v-4" stroke={ink} strokeWidth="1.8" />
    </g>
  ),
  review: (
    <g>
      <path d="M19.4 11h11.2v14H19.4z" fill={sheet} stroke={ink} strokeWidth="1.4" />
      <rect x="22.6" y="9.6" width="4.8" height="2.6" fill={ink} />
      <path d="M25.6 16h3.4M25.6 20.6h3.4" stroke={pipe} strokeWidth="1.2" />
      <path layer-name="Tick" d="M21 15.8l1.2 1.3 2-2.6" fill="none" stroke="var(--color-good-text)" strokeWidth="1.5" />
      <path layer-name="Tick" d="M21 20.4l1.2 1.3 2-2.6" fill="none" stroke="var(--color-good-text)" strokeWidth="1.5" />
    </g>
  ),
  merge: (
    <g layer-name="Crate"><rect x="21.6" y="13" width="10" height="10.6" fill={gold} stroke={ink} strokeWidth="1.4" /><path d="M21.6 16.6h10M26.6 13v3.6" stroke={ink} strokeWidth="1.2" /></g>
  ),
}

const solder = (
  <g>
    <path d="M18.6 22.4h14v2.2h-14z" fill="var(--color-good-text)" />
    <path d="M27.6 20.4h3.4v2h-3.4z" fill={ink} />
    <g layer-name="Iron"><path d="M32.6 8l-3 5" stroke={gold} strokeWidth="3.4" /><path d="M29.6 13l-4.6 8.4" stroke={ink} strokeWidth="1.6" /></g>
    <rect layer-name="Smoke" x="23.8" y="16.4" width="2" height="2" fill={pipe} />
    {sparks(24, 20.4)}
  </g>
)

const hammer = (
  <g>
    <rect x="25" y="21.4" width="8" height="3.2" fill={pipe} />
    <g layer-name="Hammer"><path d="M20.4 20.4l8-9.4" stroke={gold} strokeWidth="2.2" /><path d="M25 6.6l7.4 6.2" stroke={ink} strokeWidth="4.4" /></g>
    {sparks(28, 19.6)}
  </g>
)

export default function Gear({
  does = 'fix',
  wears = '',
  seed = 0,
  most = true,
}: {
  does?: string
  wears?: string
  seed?: number
  most?: boolean
}) {
  const kind = does as keyof typeof heads
  const worn = (['fix', 'test', 'merge'].includes(wears) ? wears : kind) as keyof typeof heads
  const tool = kind === 'fix' ? (seed % 2 ? hammer : solder) : hands[kind]
  return (
    <span data-gear="" layer-name="Gear" style={{ display: 'block', position: 'absolute', inset: 0, pointerEvents: 'none' }}>
      <svg layer-name="Worn" viewBox="0 0 24 24" aria-hidden="true" style={{ position: 'absolute', inset: 0, width: '100%', height: '100%', overflow: 'visible' }}>{kind in heads && heads[worn]}</svg>
      {most && kind in heads && <svg layer-name="Held" viewBox="0 0 24 24" aria-hidden="true" style={{ position: 'absolute', inset: 0, width: '100%', height: '100%', overflow: 'visible', zIndex: 1 }}>{tool}</svg>}
    </span>
  )
}
