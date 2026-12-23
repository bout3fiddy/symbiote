import Words from './words'

export default function Code({
  lines = [
    { n: 118, text: 'const kept = await store.read(id)', tone: '' },
    { n: 119, text: 'if (kept.size === body.size) return kept', tone: 'mark' },
    { n: null, text: 'await store.write(id, body)', tone: 'cut' },
    { n: 120, text: 'await store.write(id, body, { after: kept.version })', tone: 'add' },
    { n: 121, text: 'return store.read(id)', tone: '' },
  ],
}: {
  lines?: { n: number | null; text: string; tone: string }[]
}) {
  const wash: Record<string, string> = { mark: 'var(--color-bug)', cut: 'var(--color-pipe)', add: 'var(--color-good-text)' }
  const sign: Record<string, string> = { cut: '-', add: '+' }
  return (
    <div layer-name="Code" style={{ display: 'flex', flexDirection: 'column', overflowX: 'auto', backgroundColor: 'var(--color-paper)', border: 'var(--spacing-hair) solid var(--color-line)', paddingTop: 'var(--spacing-s)', paddingBottom: 'var(--spacing-s)' }}>
      {lines.map((l, k) =>
        l.tone === 'file' || l.tone === 'gap' ? (
          <div key={k} style={{ display: 'flex', paddingLeft: 'var(--spacing-m)', paddingTop: 'var(--spacing-s)', paddingBottom: 'var(--spacing-s)' }}>
            <Words kind="small" tone="quiet">{l.tone === 'gap' ? 'lines left out' : l.text}</Words>
          </div>
        ) : (
          <div key={k} style={{ display: 'flex', width: 'max-content', minWidth: '100%', boxShadow: wash[l.tone] ? `inset 4px 0 0 ${wash[l.tone]}` : 'none', opacity: l.tone === 'cut' ? 0.72 : 1 }}>
            <span style={{ width: 52, flexShrink: 0, textAlign: 'right', paddingRight: 'var(--spacing-m)', boxSizing: 'border-box', color: 'var(--color-quiet)', fontFamily: 'var(--font-plate)', fontSize: 'var(--text-small)', lineHeight: 'var(--leading-body)' }}>{sign[l.tone] ?? l.n ?? ''}</span>
            <span style={{ whiteSpace: 'pre', paddingRight: 'var(--spacing-m)', color: 'var(--color-ink)', fontFamily: 'var(--font-plate)', fontSize: 'var(--text-small)', fontWeight: l.tone === '' ? 400 : 600, lineHeight: 'var(--leading-body)', textDecoration: l.tone === 'cut' ? 'line-through' : 'none' }}>{l.text}</span>
          </div>
        ),
      )}
    </div>
  )
}
