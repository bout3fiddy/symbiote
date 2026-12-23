import State from './state'

export default function Key({
  children = [
    <State key="a" kind="checked" />,
    <State key="b" kind="bare" />,
    <State key="c" kind="open" word="Open bug" />,
    <State key="d" kind="fixed" />,
    <State key="e" kind="working" word="Symbiote" />,
  ],
}: {
  children?: JSX.Element[]
}) {
  return <div layer-name="Key" style={{ display: 'flex', flexWrap: 'wrap', columnGap: 'var(--spacing-m)', rowGap: 'var(--spacing-s)' }}>{children}</div>
}
