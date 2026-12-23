import State from './state'

export default function Key({
  children = [<State key="a" kind="working" />, <State key="b" kind="open" />, <State key="c" kind="checked" />, <State key="d" kind="bare" />],
}: {
  children?: JSX.Element[]
}) {
  return <div layer-name="Key" style={{ display: 'flex', flexWrap: 'wrap', columnGap: 'var(--spacing-l)', rowGap: 'var(--spacing-s)' }}>{children}</div>
}
