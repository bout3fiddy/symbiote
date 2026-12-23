import Words from './words'
import Steps from './steps'

export default function Job({
  file = 'http_blob.ts',
  area = 'Storage',
  doing = 'Writing a fix',
  time = '1:42',
  states = ['done', 'done', 'done', 'now', 'wait', 'wait', 'wait'],
  href = '',
}: {
  file?: string
  area?: string
  doing?: string
  time?: string
  states?: string[]
  href?: string
}) {
  return (
    <a layer-name="Job" {...(href ? { href, 'data-press': '' } : {})} style={{ display: 'flex', flexDirection: 'column', gap: 'var(--spacing-m)', color: 'inherit', textDecoration: 'none' }}>
      <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'flex-start', gap: 'var(--spacing-m)' }}>
        <div style={{ display: 'flex', flexDirection: 'column', gap: 2, minWidth: 0 }}>
          <Words firm>{doing}</Words>
          <Words kind="small" tone="quiet">{`${file} in ${area}`}</Words>
        </div>
        <div style={{ display: 'flex', flexShrink: 0 }}><Words kind="title">{time}</Words></div>
      </div>
      <Steps states={states} />
    </a>
  )
}
