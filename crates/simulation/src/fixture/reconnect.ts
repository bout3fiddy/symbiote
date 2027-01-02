import { halt, is_left, recover, restore } from './chunk'
import { enter, to_inside, to_outside } from './links'
import { moved_to, place_of, project_of, whole_of } from './route'

type Timer = { at: number; go: () => void }
type Asked = { url: string; end: (said: unknown) => Promise<void>; fail: () => Promise<void> }

const turn = setImmediate
const settle = async () => {
  for (let k = 0; k < 40; k++) await new Promise((done) => turn(done))
}
let clock = 0
let last = 0
const timers = new Map<number, Timer>()
const asked: Asked[] = []
const heard: Record<string, () => void> = {}
const server_ms = 5_000_000_000_000
let feed: { onmessage?: (event: { data: string }) => void; onerror?: () => void } = {}

const advance = async (ms: number) => {
  const until = clock + ms
  for (;;) {
    const next = [...timers].filter(([, { at }]) => at <= until).sort((a, b) => a[1].at - b[1].at)[0]
    if (!next) break
    clock = next[1].at
    timers.delete(next[0])
    next[1].go()
    await settle()
  }
  clock = until
}

performance.now = () => clock
Math.random = () => 0.5
const fake = {
  setTimeout: (go: () => void, ms = 0) => (timers.set(++last, { at: clock + ms, go }), last),
  clearTimeout: (id: number) => void timers.delete(id),
  addEventListener: (name: string, go: () => void) => (heard[name] = go),
  document: { visibilityState: 'visible', addEventListener() {} },
  EventSource: class {
    static CLOSED = 2
    readyState = 1
    constructor() {
      feed = this
    }
    close() {}
  },
  fetch: (url: string) => new Promise((give, refuse) => {
    const end = (said: unknown) => (give(new Response(JSON.stringify(said), { headers: { 'x-now': String(server_ms + clock) } })), settle())
    asked.push({ url, end, fail: () => (refuse(new Error('cut')), settle()) })
  }),
}
Object.assign(globalThis, fake)
Bun.plugin({
  name: 'hooks',
  setup(build) {
    const hooks = { useState: (value: unknown) => [value, () => {}], useEffect() {}, useLayoutEffect() {} }
    build.module('preact/hooks', () => ({ exports: hooks, loader: 'object' }))
  },
})
const store = await import('./store')

const sheet = (project: string, boot: number, version: number, more = {}) => ({ project, boot, version, since: 0, lean: false, runs: [], rows: [], gone: [], ...more })
const row = (id: number) => ({ id, is_over: false, found_ms: 1 })
const shown = (name: string) => {
  const yard = store.useYards().yards.get(name)
  return yard && [yard.boot, yard.version, yard.lean, yard.rows.map(({ id }) => id)]
}
const tell = async (data: string) => (feed.onmessage!({ data }), settle())
const count = async (work: () => Promise<unknown>) => {
  const before = asked.length
  await work()
  return asked.length - before
}
const five = (data: string) => count(async () => {
  for (let k = 0; k < 5; k++) await tell(data)
})

async function boots() {
  store.want(['one'])
  store.dig('one')
  const [lean, whole] = asked.slice(-2)
  await lean!.end(sheet('one', 200, 5, { lean: true, rows: [row(1)] }))
  const again = await count(() => whole!.end(sheet('one', 100, 9, { rows: [row(7)] })))
  const kept = shown('one')
  await asked.at(-1)!.end(sheet('one', 200, 5, { rows: [row(1), row(2)] }))
  const whole_now = shown('one')
  const same = await count(() => tell('one 5 200'))
  const other = await count(() => tell('one 5 300'))
  await asked.at(-1)!.end(sheet('one', 300, 5, { rows: [row(1), row(2)] }))
  const moved = shown('one')
  await tell('one 6 300')
  await asked.at(-1)!.end(sheet('one', 300, 6, { since: 5, rows: [row(3)] }))
  const part = shown('one')
  await tell('one 7 300')
  await asked.at(-1)!.end(sheet('one', 300, 7, { rows: [row(3)] }))
  return { kept, again, whole_now, same, other, moved, part, replaced: shown('one') }
}

async function crossed(name: string, boot: number, is_asked: boolean) {
  store.want([name])
  store.dig(name)
  const [lean, whole] = asked.slice(-2)
  await whole!.end(sheet(name, 100, 9, { rows: [row(7)] }))
  const old = shown(name)
  if (is_asked) await tell(`${name} 10 100`)
  const flying = asked.at(-1)!
  const again = await count(() => lean!.end(sheet(name, boot, 5, { lean: true, rows: [row(1)] })))
  const kept = shown(name)
  const late = is_asked ? await count(() => flying.end(sheet(name, 100, 10, { since: 9, rows: [row(8)] }))) : 0
  const is_whole = asked.at(-1)!.url.includes(`project=${name}&boot=0&since=0&lean=0`)
  if (boot > 100) await asked.at(-1)!.end(sheet(name, boot, 5, { rows: [row(1), row(2)] }))
  return { old, again, kept, late, is_whole, now: shown(name) }
}

async function rests() {
  await tell('one 8 300')
  await asked.at(-1)!.fail()
  const whole = [await five('one 9 300'), await count(() => advance(999)), await count(() => advance(1))]
  await asked.at(-1)!.fail()
  const longer = [await five('one 9 300'), await count(() => advance(1999)), await count(() => advance(1))]
  await asked.at(-1)!.end(sheet('one', 300, 9))
  const after = await five('one 9 300')
  store.want(['two'])
  await asked.at(-1)!.fail()
  const lean = [await five('two 2 300'), await count(() => advance(999)), await count(() => advance(1))]
  await asked.at(-1)!.end(sheet('two', 300, 2, { lean: true }))
  return { whole, longer, after, lean }
}

async function rules() {
  const said: unknown[] = []
  const ask = () => store.insist('two invariants', '300 2', '/api/invariants', (found) => said.push(found))
  const both = await count(async () => (ask(), ask()))
  await asked.at(-1)!.fail()
  const held = await count(async () => (ask(), ask()))
  const again = await count(() => advance(1000))
  await asked.at(-1)!.end({ rules: 1 })
  return { both, held, again, said: [said.filter((found) => found === null).length, said.filter((found) => found !== null).length] }
}

async function online() {
  for (let k = 0; k < 6; k++) {
    await tell(`two ${3 + k} 300`)
    await asked.at(-1)!.fail()
    if (k < 5) await advance(40_000)
  }
  const burst = await count(async () => {
    for (let k = 0; k < 5; k++) heard.online!()
    await settle()
  })
  return { yards: asked.slice(-burst || asked.length).filter(({ url }) => url.includes('yard')).length, soon: await count(() => advance(1000)) > 0 }
}

function clocks() {
  const at = store.now_ms()
  const moved = (by: number) => (store.set_clock(server_ms + clock + by), store.now_ms() - at)
  const late = [-4000, -16_000, -86_400_000].map(moved)
  Date.now = () => 1
  return { is_server: at === server_ms + clock, late, phone: store.now_ms() - at, ahead: [moved(5000), moved(0)] }
}

async function chunks(is_blocked: boolean) {
  const kept = new Map<string, string>()
  const storage = { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => void kept.set(key, value), removeItem: (key: string) => void kept.delete(key) }
  let reloads = 0
  const way = {
    build: 'first', reach: async () => 'here', reload: () => void (reloads += 1),
    kept: () => {
      if (is_blocked) throw new Error('blocked')
      return storage
    },
  }
  const offline = await recover({ ...way, reach: () => Promise.reject(new Error('cut')) }).catch(() => 'cut')
  for (let k = 0; k < 4; k++) await recover(way)
  const first = [reloads, is_left(way)]
  const second = { ...way, build: 'second' }
  for (const each of [second, way, second, way]) await recover(each)
  const next = reloads
  restore(way)
  return { offline, first, next, restored: [is_left(way), is_left(second)] }
}

async function passed(end: (way: Parameters<typeof recover>[0]) => unknown) {
  const kept = new Map<string, string>()
  const storage = { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => void kept.set(key, value), removeItem: (key: string) => void kept.delete(key) }
  const replies: (() => void)[] = []
  const cuts: AbortController[] = []
  let reloads = 0
  const way = { build: 'first', kept: () => storage, reload: () => void (reloads += 1), reach: (cut: AbortController) => new Promise<void>((give) => (cuts.push(cut), replies.push(give))) }
  const going = [recover(way)]
  const next = end(way)
  if (next) going.push(next as Promise<boolean>)
  for (const give of replies) give()
  return { said: await Promise.all(going), reloads, is_cut: cuts[0]!.signal.aborted }
}

async function stalled() {
  const reach = (cut: AbortController) => (cut.abort(), Promise.reject(new Error('cut')))
  return recover({ build: 'third', kept: () => ({ getItem: () => null, setItem() {}, removeItem() {} }), reload() {}, reach }).catch(() => 'cut')
}

async function opened(hash: string, names: string[], is_large = false) {
  const own: typeof store = await import(`./store?${names.length}${Number(is_large)}${hash.slice(1)}`)
  const before = asked.length
  own.start()
  await asked.at(-1)!.end({ names, yard: names.length === 1 ? sheet(names[0]!, 1, 1, { lean: true, rows: [row(1)] }) : null })
  const visit = async (link: string) => {
    const to = moved_to(link, names) || link
    Object.assign(globalThis, { location: { hash: to } })
    const at = place_of(to)
    const project = project_of(at, names)
    enter(project)
    own.want(project ? [project] : names)
    for (const name of whole_of(at, names, is_large)) own.dig(name)
    await settle()
    const urls = asked.slice(before).map(({ url }) => url)
    return [project, at[1], urls.filter((url) => url.includes('lean=0')).length]
  }
  const first = await visit(hash)
  const links = [to_inside('run', 1)]
  const inside = await visit(links[0]!)
  links.push(to_outside())
  const outside = await visit(links[1]!)
  const light = asked.slice(before).map(({ url }) => url)
  const home = await visit(`#/${names[0]}/home`)
  await asked.at(-1)!.end(sheet(names[0]!, 1, 1, { rows: [row(1), row(2)] }))
  const { lean, rows } = own.useYards().yards.get(names[0]!)!
  return { first, inside, outside, light, links, home, shown: [lean, rows.length], back: await visit('') }
}

function followed(hash: string, ...names: string[]) {
  const visit = (link: string) => {
    const to = moved_to(link, names) || link
    Object.assign(globalThis, { location: { hash: to } })
    const at = place_of(to)
    enter(project_of(at, names))
    return [to, at[0], at[1], at[3]]
  }
  return [visit(hash), visit(to_inside('bug', 1)), visit(to_outside())]
}

store.start()
await asked.at(-1)!.end({ names: ['one', 'two', 'three', 'four', 'five'], yard: null })
const said = { boots: await boots(), rests: await rests(), rules: await rules(), online: await online(), clocks: clocks(), chunks: [await chunks(false), await chunks(true)],
  crossed: [await crossed('three', 200, false), await crossed('four', 200, true), await crossed('five', 100, false)],
  passed: [await passed(restore), await passed(halt), await passed(recover), await stalled()],
  opened: [await opened('', ['solo']), await opened('', ['solo'], true), await opened('#/solo', ['solo']), await opened('#/solo', ['solo'], true), await opened('#/performance', ['solo']), await opened('', ['solo', 'duo'])],
  moved: [['#/performance', 'solo'], ['#/performance', 'solo', 'performance'], ['#/performance'], ['#/bugs/open', 'solo'], ['#/solo', 'solo'], ['#/constructor', 'solo']].map(([hash, ...names]) => moved_to(hash!, names)),
  followed: [
    followed('#/performance', 'solo'), followed('#/code', 'solo'), followed('#/code/a%2Fb', 'solo'),
    followed('#/performance', 'solo', 'performance'), followed('#/code', 'solo', 'code'),
  ],
  views: ['#/solo/home', '#/solo/bugs/open', '#/solo/code/a', '#/solo/rules', '#/solo/now', '#/%', '#/solo/now//run:1', '#/solo/now//bug:1', '#/solo', '#/solo///run:1', '#/solo///bug:1'].map((hash) => [place_of(hash)[1], ...[false, true].map((is_large) => whole_of(place_of(hash), ['solo'], is_large).length)]),
}
console.log(JSON.stringify(said))
process.exit(0)
