import type { ComponentChildren, ComponentProps, FunctionComponent } from 'preact'
import band from './parts/band'
import bench from './parts/bench'
import focus from './parts/focus'
import key from './parts/key'
import panel from './parts/panel'
import project from './parts/project'

type Holds<P> = FunctionComponent<Omit<P, 'children'> & { children?: ComponentChildren }>

export { default as Agent } from './parts/agent'
export { default as Area } from './parts/area'
export { default as Back } from './parts/back'
export { default as Bars } from './parts/bars'
export { default as Choice } from './parts/choice'
export { default as Code } from './parts/code'
export { default as Columns } from './parts/columns'
export { default as Diagram } from './parts/diagram'
export { default as Empty } from './parts/empty'
export { default as Event } from './parts/event'
export { default as Face } from './parts/face'
export { default as Strand } from './parts/strand'
export { default as Strip } from './parts/strip'
export { default as Field } from './parts/field'
export { default as Figure } from './parts/figure'
export { default as Job } from './parts/job'
export { default as Lines } from './parts/lines'
export { default as Mark } from './parts/mark'
export { default as Meter } from './parts/meter'
export { default as Passenger } from './parts/passenger'
export { default as Piles } from './parts/piles'
export { default as Prose } from './parts/prose'
export { default as Row } from './parts/row'
export { default as Scatter } from './parts/scatter'
export { default as State } from './parts/state'
export { default as Steps } from './parts/steps'
export { default as Tabs } from './parts/tabs'
export { default as Trends } from './parts/trends'
export { default as Uses } from './parts/uses'
export { default as Words } from './parts/words'
export { default as Names } from './parts/names'
export { default as Switch } from './parts/switch'
export { default as Tally } from './parts/tally'
export const Band = band as unknown as Holds<ComponentProps<typeof band>>
export const Bench = bench as unknown as Holds<ComponentProps<typeof bench>>
export const Focus = focus as unknown as Holds<ComponentProps<typeof focus>>
export const Key = key as unknown as Holds<ComponentProps<typeof key>>
export const Panel = panel as unknown as Holds<ComponentProps<typeof panel>>
export const Project = project as unknown as Holds<ComponentProps<typeof project>>
