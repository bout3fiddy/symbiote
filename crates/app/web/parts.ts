import type { ComponentChildren, ComponentProps, FunctionComponent } from 'preact'
import key from './parts/key'
import panel from './parts/panel'

type Holds<P> = FunctionComponent<Omit<P, 'children'> & { children?: ComponentChildren }>

export { default as Back } from './parts/back'
export { default as Bars } from './parts/bars'
export { default as Chart } from './parts/chart'
export { default as Choice } from './parts/choice'
export { default as Code } from './parts/code'
export { default as Columns } from './parts/columns'
export { default as Empty } from './parts/empty'
export { default as Event } from './parts/event'
export { default as Field } from './parts/field'
export { default as Figure } from './parts/figure'
export { default as Hull } from './parts/hull'
export { default as Job } from './parts/job'
export { default as Lines } from './parts/lines'
export { default as Mark } from './parts/mark'
export { default as Meter } from './parts/meter'
export { default as Row } from './parts/row'
export { default as Scatter } from './parts/scatter'
export { default as State } from './parts/state'
export { default as Steps } from './parts/steps'
export { default as Tabs } from './parts/tabs'
export { default as Words } from './parts/words'
export const Key = key as unknown as Holds<ComponentProps<typeof key>>
export const Panel = panel as unknown as Holds<ComponentProps<typeof panel>>
