import Words from './words'
import State from './state'

export default function Row({
  title = 'A resumed upload can overwrite a newer picture',
  note = 'http_blob.ts in Storage',
  end = <State kind="open" />,
  lead,
  href = '',
  chosen = false,
  last = false,
}: {
  title?: string
  note?: string
  end?: JSX.Element
  lead?: JSX.Element
  href?: string
  chosen?: boolean
  last?: boolean
}) {
  return (
    <a
      layer-name="Row"
      {...(href ? { href, 'data-press': '' } : {})}
      style={{
        display: 'flex',
        alignItems: 'center',
        gap: 'var(--spacing-m)',
        boxSizing: 'border-box',
        minHeight: 'var(--spacing-bar)',
        paddingTop: 'var(--spacing-s)',
        paddingBottom: 'var(--spacing-s)',
        borderBottom: last ? 'none' : 'var(--spacing-hair) solid var(--color-seam)',
        backgroundColor: chosen ? 'var(--color-deck)' : undefined,
        boxShadow: chosen ? '-8px 0 0 var(--color-deck), 8px 0 0 var(--color-deck)' : undefined,
        color: 'inherit',
        textDecoration: 'none',
      }}
    >
      {lead}
      <div layer-name="Name" style={{ display: 'flex', flexDirection: 'column', gap: 2, flex: '1 1 0', minWidth: 0 }}>
        <Words firm>{title}</Words>
        {note !== '' && <Words kind="small" tone="quiet">{note}</Words>}
      </div>
      {end}
    </a>
  )
}
