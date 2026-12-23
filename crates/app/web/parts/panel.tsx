import Words from './words'

export default function Panel({
  title = 'Files most likely to break',
  note = 'Worst first. Tap a file for its history.',
  bare = false,
  end,
  children = [<Words key="a">What the panel holds goes here.</Words>],
}: {
  title?: string
  note?: string
  bare?: boolean
  end?: JSX.Element
  children?: JSX.Element[]
}) {
  return (
    <section
      layer-name="Panel"
      style={{
        display: 'flex',
        flexDirection: 'column',
        gap: 'var(--spacing-m)',
        boxSizing: 'border-box',
        minWidth: 0,
        width: '100%',
        padding: bare ? 0 : 'var(--spacing-m)',
        backgroundColor: bare ? 'transparent' : 'var(--color-sheet)',
        border: bare ? 'none' : 'var(--spacing-hair) solid var(--color-line)',
      }}
    >
      {title !== '' && (
        <header layer-name="Head" style={{ display: 'flex', alignItems: 'flex-start', gap: 'var(--spacing-m)' }}>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-xs)', flex: '1 1 0', minWidth: 0 }}>
            <Words kind="title">{title}</Words>
            {note !== '' && <Words kind="small" tone="quiet">{note}</Words>}
          </div>
          {end}
        </header>
      )}
      {children}
    </section>
  )
}
