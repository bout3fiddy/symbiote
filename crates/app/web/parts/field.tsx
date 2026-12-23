export default function Field({
  hint = 'Find a file',
  value = '',
}: {
  hint?: string
  value?: string
}) {
  return (
    <input
      layer-name="Field"
      type="search"
      placeholder={hint}
      aria-label={hint}
      defaultValue={value}
      style={{
        boxSizing: 'border-box',
        width: '100%',
        height: 'var(--spacing-target)',
        paddingLeft: 'var(--spacing-m)',
        paddingRight: 'var(--spacing-m)',
        backgroundColor: 'var(--color-yard)',
        border: '1px solid var(--color-seam)',
        borderRadius: 'var(--radius-plate)',
        color: 'var(--color-text)',
        fontFamily: 'var(--font-read)',
        fontSize: 16,
        lineHeight: 'var(--leading-body)',
      }}
    />
  )
}
