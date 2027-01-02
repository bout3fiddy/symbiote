import { useMemo } from 'preact/hooks'
import type { Facts } from './facts'
import { woken_of } from './facts'

export const use_woken = <T,>(facts: Facts, now: number, make: () => T, more: unknown[] = []): T => useMemo(make, [facts, woken_of(facts, now), ...more])
