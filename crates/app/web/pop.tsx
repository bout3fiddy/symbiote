import type { ComponentChildren } from 'preact'
import { useLayoutEffect, useRef } from 'preact/hooks'
import { is_calm } from './hop'
import { to_outside } from './links'
import { Words } from './parts'

type Crumb = { name: string; href: string }

const open_ms = 380
const close_ms = 200
const last = { x: innerWidth / 2, y: innerHeight / 2 }

export function follow(): void {
  addEventListener('pointerdown', ({ clientX, clientY }) => Object.assign(last, { x: clientX, y: clientY }), { passive: true, capture: true })
}

const origin = (box: DOMRect) => `${Math.max(0, Math.min(box.width, last.x - box.left)).toFixed(0)}px ${Math.max(0, Math.min(box.height, last.y - box.top)).toFixed(0)}px`

export function Pop({ crumbs, level, name, above, children }: { crumbs: Crumb[]; level: string; name: string; above?: ComponentChildren; children: ComponentChildren }) {
  const box = useRef<HTMLDialogElement>(null)
  const inner = useRef<HTMLDivElement>(null)
  const depth = useRef(0)
  const close = () => {
    const leave = () => { location.hash = to_outside() }
    if (is_calm()) return leave()
    box.current!.animate({ transform: 'scale(0.94)', opacity: 0 }, { duration: close_ms, easing: 'ease-in', fill: 'forwards' }).onfinish = leave
  }
  useLayoutEffect(() => {
    const own = box.current!
    own.showModal()
    own.focus()
    if (!is_calm()) {
      own.style.transformOrigin = origin(own.getBoundingClientRect())
      own.animate([{ transform: 'scale(0.06)', opacity: 0.4 }, { opacity: 1, offset: 0.3 }, { transform: 'none' }], { duration: open_ms, easing: 'cubic-bezier(0.2, 1.1, 0.3, 1)' })
    }
    return () => own.close()
  }, [])
  useLayoutEffect(() => {
    const own = inner.current!
    const deeper = crumbs.length >= depth.current
    if (depth.current > 0 && !is_calm()) {
      own.style.transformOrigin = origin(own.getBoundingClientRect())
      own.animate([{ transform: deeper ? 'scale(0.5)' : 'scale(1.35)', opacity: 0 }, { transform: 'none', opacity: 1 }], { duration: open_ms, easing: 'cubic-bezier(0.2, 0.9, 0.2, 1)' })
    }
    own.scrollTop = 0
    depth.current = crumbs.length
  }, [level])
  return (
    <dialog class="pop" ref={box} tabIndex={-1} aria-label={name} onCancel={(e) => (e.preventDefault(), close())} onClick={(e) => e.target === box.current && close()}>
      {above && <div class="above">{above}</div>}
      <div class="sheet">
        <header class="crumbs">
          <nav>{crumbs.map(({ name: each, href }, k) => <a key={href} href={href} aria-current={k === crumbs.length - 1 ? 'page' : undefined}><Words kind="small" firm cut tone={k === crumbs.length - 1 ? 'ink' : 'quiet'}>{each}</Words></a>)}</nav>
          <button class="close" onClick={close} aria-label="Close"><svg width="16" height="16" viewBox="0 0 16 16"><path d="M2 2L14 14M14 2L2 14" /></svg></button>
        </header>
        <div class="level" key={level} ref={inner}>{children}</div>
      </div>
    </dialog>
  )
}
