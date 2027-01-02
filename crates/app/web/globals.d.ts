import type { JSX as Preact } from 'preact'

declare global {
  var first: (AbortController & { reply: Promise<Response> }) | undefined
  namespace JSX {
    type Element = Preact.Element
  }
}

declare module 'preact' {
  interface Attributes {
    'layer-name'?: string
  }
  namespace JSX {
    interface HTMLAttributes {
      'layer-name'?: string
    }
    interface SVGAttributes {
      'layer-name'?: string
    }
  }
}
