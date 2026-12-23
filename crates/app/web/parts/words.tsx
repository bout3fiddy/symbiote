const paint = { ink: 'var(--color-ink)', quiet: 'var(--color-quiet)', bug: 'var(--color-bug-text)', good: 'var(--color-good-text)', work: 'var(--color-work)', light: 'var(--color-sheet)' }
const sizes = { small: 'var(--text-small)', body: 'var(--text-body)', title: 'var(--text-title)', figure: 'var(--text-figure)', hero: 'var(--text-hero)' }
const leads = { small: 'var(--leading-small)', body: 'var(--leading-body)', title: 'var(--leading-title)', figure: 'var(--leading-figure)', hero: 'var(--leading-hero)' }

export default function Words({
  kind = 'body',
  tone = 'ink',
  firm = false,
  cut = false,
  plate = false,
  children = 'Words on the page',
}: {
  kind?: 'small' | 'body' | 'title' | 'figure' | 'hero'
  tone?: 'ink' | 'quiet' | 'bug' | 'good' | 'work' | 'light'
  firm?: boolean
  cut?: boolean
  plate?: boolean
  children?: string
}) {
  const large = kind === 'figure' || kind === 'hero'
  return (
    <span
      layer-name="Words"
      style={{
        color: paint[tone],
        fontFamily: large || plate ? 'var(--font-plate)' : 'var(--font-read)',
        fontSize: sizes[kind],
        lineHeight: leads[kind],
        fontWeight: large ? 'var(--weight-loud)' : firm || kind === 'title' ? 'var(--weight-firm)' : 'var(--weight-read)',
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
