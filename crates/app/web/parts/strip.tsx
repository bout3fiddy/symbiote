const paint: Record<string, string> = {
  critical: 'var(--color-bug-deep)',
  high: 'var(--color-bug-text)',
  medium: 'var(--color-bug)',
  low: 'var(--color-bug-low)',
  unrated: 'var(--color-pipe)',
  bug: 'var(--color-bug)',
  plain: 'var(--color-iron)',
  dim: 'var(--color-pipe)',
  checked: 'var(--color-good)',
}
const grain = (color: string) => ({ backgroundColor: 'var(--color-wash)', backgroundImage: `conic-gradient(${color} 25%, transparent 0 50%, ${color} 0 75%, transparent 0)`, backgroundSize: '6px 6px' })
const fill = (tone: string) => (tone === 'changed' ? grain('var(--color-good)') : tone === 'claimed' ? grain('var(--color-bug)') : tone === 'bare' ? grain('var(--color-grain)') : { backgroundColor: paint[tone] })

export default function Strip({
  parts = [{ tone: 'high', share: 0.12 }, { tone: 'medium', share: 0.08 }, { tone: 'checked', share: 0.3 }, { tone: 'changed', share: 0.3 }, { tone: 'bare', share: 0.2 }],
  tall = 12,
}: {
  parts?: { tone: string; share: number }[]
  tall?: number
}) {
  return (
    <div layer-name="Strip" style={{ display: 'flex', gap: 2, width: '100%', height: tall }}>
      {parts.filter((part) => part.share > 0).map(({ tone, share }, k) => <div key={k} layer-name={tone} style={{ flexGrow: share, flexShrink: 1, flexBasis: 0, minWidth: 3, ...fill(tone) }} />)}
    </div>
  )
}
