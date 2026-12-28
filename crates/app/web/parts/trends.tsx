import Words from './words'

const paint: Record<string, string> = {
  plain: 'var(--color-iron)',
  dim: 'var(--color-pipe)',
  bare: 'var(--color-wash)',
  fixed: 'var(--color-good-text)',
}
const dashes = 'linear-gradient(90deg, var(--color-ink) 60%, transparent 60%)'
const dots = (color = '') => `conic-gradient(${color} 25%, transparent 0 50%, ${color} 0 75%, transparent 0)`
const fill = (tone: string, dotted: boolean) => (dotted ? { backgroundImage: dots(paint[tone]), backgroundSize: '6px 6px' } : { backgroundColor: paint[tone] })
const sum = (parts: { value: number }[]) => parts.reduce((all, part) => all + part.value, 0)

export default function Trends({
  days = ['21 Dec', '22 Dec', '23 Dec', '24 Dec', '25 Dec', '26 Dec', 'Today so far'],
  period = 'Last 24 hours',
  rows = [
    { name: 'Fixes merged', value: '31', said: ['4', '9', '12', '8', '21', '34', '14'], parts: [4, 9, 12, 8, 21, 34, 14].map((value) => [{ tone: 'fixed', value }]) },
    { name: 'Cents a merged fix', value: '24', said: ['410', '96', '71', '88', '43', '22', '26'], goal: 10, tall: 88, names: [{ name: 'Fixing 16', tone: 'plain' }, { name: 'Finding 8', tone: 'dim' }, { name: 'Goal 10', tone: 'goal' }], parts: [[150, 260], [51, 45], [40, 31], [52, 36], [29, 14], [15, 7], [17, 9]].map(([plain = 0, dim = 0]) => [{ tone: 'plain', value: plain }, { tone: 'dim', value: dim }]) },
    { name: 'Repairs that get through', value: '78%', said: ['36%', '58%', '66%', '61%', '74%', '81%', '77%'], parts: [36, 58, 66, 61, 74, 81, 77].map((value) => [{ tone: 'fixed', value }, { tone: 'bare', value: 100 - value }]) },
  ],
  at = -1,
  wide = 1132,
}: {
  days?: string[]
  period?: string
  rows?: { name: string; value: string; said: string[]; parts: { tone: string; value: number }[][]; goal?: number; tall?: number; names?: { name: string; tone: string }[] }[]
  at?: number
  wide?: number
}) {
  const narrow = wide < 700
  const side = narrow ? wide : Math.floor((wide - 80) / 3)
  const plot = narrow ? wide : wide - side - 40
  const cell = Math.floor(plot / days.length)
  const bar = Math.min(44, cell - 12)
  return (
    <div layer-name="Trends" style={{ display: 'flex', flexDirection: 'column', gap: narrow ? 'var(--spacing-l)' : 'var(--spacing-m)', width: wide }}>
      <div layer-name="Days" style={{ display: 'flex', flexDirection: narrow ? 'column' : 'row', alignItems: narrow ? 'flex-start' : 'flex-end', gap: narrow ? 'var(--spacing-s)' : 40 }}>
        <div style={{ display: 'flex', width: side }}><Words kind="small" firm={at >= 0} tone={at >= 0 ? 'ink' : 'quiet'}>{at >= 0 ? days[at] : period}</Words></div>
        <div style={{ display: 'flex', alignItems: 'flex-end', width: plot }}>
          {days.map((day, k) => <div key={day} style={{ display: 'flex', width: cell, paddingRight: 'var(--spacing-xs)' }}><Words kind="small" firm={k === at} tone={k === at ? 'ink' : 'quiet'}>{day}</Words></div>)}
        </div>
      </div>
      {rows.map(({ name, value, said, parts, goal = 0, tall = 60, names = [] }) => {
        const sizes = parts.map(sum)
        const usual = [...sizes].filter((size) => size > 0).sort((a, b) => a - b)
        const most = goal > 0 ? 3 * (usual[Math.floor(usual.length / 2)] ?? 0) : Infinity
        const top = Math.max(1, goal, ...sizes.filter((size) => size <= most))
        return (
          <div key={name} layer-name={name} style={{ display: 'flex', flexDirection: narrow ? 'column' : 'row', gap: narrow ? 'var(--spacing-xs)' : 40 }}>
            <div layer-name="Reading" style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-xs)', width: side }}>
              <div style={{ display: 'flex', flexWrap: 'wrap', alignItems: 'baseline', columnGap: 'var(--spacing-s)' }}>
                <Words kind="figure">{value}</Words>
                <Words kind="small" firm>{name}</Words>
              </div>
              {names.length > 0 && (
                <div style={{ display: 'flex', flexWrap: 'wrap', columnGap: 'var(--spacing-m)' }}>
                  {names.map((each) => (
                    <span key={each.tone} style={{ display: 'inline-flex', alignItems: 'center', gap: 'var(--spacing-s)' }}>
                      <span style={{ display: 'block', width: each.tone === 'goal' ? 16 : 12, height: each.tone === 'goal' ? 2 : 12, ...(each.tone === 'goal' ? { backgroundImage: dashes, backgroundSize: '10px 2px' } : { backgroundColor: paint[each.tone] }) }} />
                      <Words kind="small" tone="quiet">{each.name}</Words>
                    </span>
                  ))}
                </div>
              )}
            </div>
            <div layer-name="Drawing" style={{ display: 'flex', position: 'relative', width: plot, height: tall + 24, borderBottom: 'var(--spacing-hair) solid var(--color-line)' }}>
              <div layer-name="Plot" style={{ display: 'flex', width: plot }}>
                {parts.map((each, k) => {
                  const size = sizes[k]!
                  const drawn = each.filter((part) => part.value > 0)
                  return (
                    <div key={days[k]} style={{ display: 'flex', flexDirection: 'column', justifyContent: 'flex-end', width: cell }}>
                      <Words kind="small" firm={k === at} tone={k === at ? 'ink' : 'quiet'}>{said[k]}</Words>
                      <div style={{ display: 'flex', flexDirection: 'column', gap: 2, width: bar, marginTop: 4 }}>
                        {size > top && <div layer-name="Cut" style={{ height: 5, backgroundColor: paint[drawn.at(-1)!.tone] }} />}
                        <div style={{ display: 'flex', flexDirection: 'column-reverse', gap: 1, height: size > top ? tall - 7 : (tall * size) / top, minHeight: size > 0 ? 2 : 0, overflow: 'hidden' }}>
                          {drawn.map((part) => <div key={part.tone} style={{ flexShrink: 0, height: (tall * part.value) / top, minHeight: 2, ...fill(part.tone, k === parts.length - 1 && part.tone !== 'bare') }} />)}
                        </div>
                      </div>
                    </div>
                  )
                })}
              </div>
              {goal > 0 && <div layer-name="Goal" style={{ position: 'absolute', left: 0, bottom: Math.round((tall * goal) / top), width: plot, height: 2, backgroundImage: dashes, backgroundSize: '10px 2px' }} />}
            </div>
          </div>
        )
      })}
    </div>
  )
}
