const paint = { text: 'var(--color-text)', quiet: 'var(--color-quiet)', breach: 'var(--color-breach)', sealed: 'var(--color-sealed)', core: 'var(--color-core)' }
const sizes = { small: 'var(--text-small)', body: 'var(--text-body)', title: 'var(--text-title)', figure: 'var(--text-figure)', hero: 'var(--text-hero)' }
const leads = { small: 'var(--leading-small)', body: 'var(--leading-body)', title: 'var(--leading-title)', figure: 'var(--leading-figure)', hero: 'var(--leading-hero)' }

export default function Words({
  kind = 'body',
  tone = 'text',
  firm = false,
  cut = false,
  plate = false,
  children = 'Words on the dock',
}: {
  kind?: 'small' | 'body' | 'title' | 'figure' | 'hero'
  tone?: 'text' | 'quiet' | 'breach' | 'sealed' | 'core'
  firm?: boolean
  cut?: boolean
  plate?: boolean
  children?: string
}) {
  const large = kind === 'figure' || kind === 'hero' || kind === 'title'
  return (
    <span
      layer-name="Words"
      style={{
        color: paint[tone],
        fontFamily: large || plate ? 'var(--font-plate)' : 'var(--font-read)',
        fontSize: sizes[kind],
        lineHeight: leads[kind],
        fontWeight: firm || large ? 'var(--weight-firm)' : 'var(--weight-read)',
        letterSpacing: large ? '-0.03em' : 'normal',
        fontVariantNumeric: 'tabular-nums',
        minWidth: 0,
        overflow: cut ? 'hidden' : 'visible',
        textOverflow: 'ellipsis',
        whiteSpace: cut ? 'nowrap' : 'normal',
        overflowWrap: 'break-word',
      }}
    >
      {children}
    </span>
  )
}
