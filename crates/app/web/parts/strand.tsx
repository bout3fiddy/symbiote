const paint: Record<string, string> = { now: 'var(--color-work)', bug: 'var(--color-bug)', hard: 'var(--color-iron)', checked: 'var(--color-good)', changed: 'var(--color-good-mid)', bare: 'var(--color-stone)' }
const between = 2

export default function Strand({
  lines = 1240,
  ground = 'checked',
  marks = [{ id: '1', from: 268, to: 282, tone: 'bug' }, { id: 'chat_news', from: 700, to: 780, tone: 'hard' }],
  chosen = '',
  wide = 820,
}: {
  lines?: number
  ground?: 'checked' | 'changed' | 'bare'
  marks?: { id: string; from: number; to: number; tone: 'bug' | 'hard' | 'now' }[]
  chosen?: string
  wide?: number
}) {
  const side = wide < 500 ? 13 : 16
  const across = Math.max(1, Math.floor((wide + between) / (side + between)))
  const each = Math.max(1, Math.ceil(lines / (across * 8)))
  const cells = Array.from({ length: Math.ceil(lines / each) }, (_, k) => {
    const [from, to] = [k * each + 1, (k + 1) * each]
    const inside = marks.filter((mark) => mark.from <= to && mark.to >= from)
    return inside.find((mark) => mark.tone === 'now') ?? inside.find((mark) => mark.tone === 'bug') ?? inside[0]
  })
  return (
    <div layer-name="Strand" style={{ display: 'flex', flexWrap: 'wrap', gap: between, width: wide }}>
      {cells.map((mark, k) => (
        <div key={k} layer-name={mark ? mark.tone : 'line'} data-mark={mark?.id} style={{ boxSizing: 'border-box', width: side, height: side, backgroundColor: paint[mark?.tone ?? ground], outline: mark && mark.id === chosen ? '2px solid var(--color-ink)' : 'none' }} />
      ))}
    </div>
  )
}
