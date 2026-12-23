import { existsSync, readFileSync, readdirSync, writeFileSync } from 'node:fs'
import path from 'node:path'
import { stamp } from './stamp'

type Part = { name: string; about: string; file: string; paper: string; uses: string[]; sent: string }
type Answer = { result?: { content?: { type: string; text?: string }[]; isError?: boolean }; error?: { message: string } }

const web = path.resolve(import.meta.dir, '..')
const server = 'http://127.0.0.1:29979/mcp'
const manifest = path.join(web, 'design_components.json')
const book = JSON.parse(readFileSync(manifest, 'utf8')) as { about: string; components: Part[] }
let session = ''
let turn = 0

async function post(method: string, params: unknown): Promise<Answer> {
  turn += 1
  const reply = await fetch(server, {
    method: 'POST',
    headers: { 'content-type': 'application/json', accept: 'application/json, text/event-stream', ...(session ? { 'mcp-session-id': session } : {}) },
    body: JSON.stringify({ jsonrpc: '2.0', id: turn, method, params }),
  })
  session = reply.headers.get('mcp-session-id') ?? session
  const line = (await reply.text()).split('\n').find((each) => each.startsWith('data: '))
  if (!line) throw new Error(`Paper gave no answer to ${method}`)
  return JSON.parse(line.slice(6)) as Answer
}

export async function call(name: string, args: Record<string, unknown>): Promise<string> {
  const answer = await post('tools/call', { name, arguments: args })
  const text = (answer.result?.content ?? []).map((each) => each.text ?? '').join('\n')
  if (answer.error || answer.result?.isError) throw new Error(answer.error?.message ?? text)
  return text
}

export async function hello(): Promise<void> {
  await post('initialize', { protocolVersion: '2025-03-26', capabilities: {}, clientInfo: { name: 'symbiote-design', version: '1' } })
}

const values = new Map((JSON.parse(readFileSync(path.join(web, 'tokens.json'), 'utf8')) as { tokens: string[][] }).tokens.map((each) => [each[1]!, each[2]!]))

function source(part: Part): string {
  const plain = (inside: string, names: RegExp) => inside.replace(names, (_, name: string) => values.get(name) ?? '0ms')
  const text = plain(readFileSync(path.join(web, part.file), 'utf8'), /var\((--(?:time-\w+|ease-\w+|spacing-hair))\)/g)
    .replace(/<pattern[^]*?<\/pattern>/g, (inside) => plain(inside, /var\((--color-[\w-]+)\)/g))
    .replace(/<text[^]*?<\/text>/g, (inside) => plain(inside, /var\((--(?:font|weight)-\w+)\)/g))
  return text.replace(/from '\.\/(\w+)'/g, (_, stem: string) => {
    const found = book.components.find((each) => each.file === `parts/${stem}.tsx`)
    if (!found?.paper) throw new Error(`${part.name} needs ${stem} in Paper first`)
    return `from 'paper:components/${found.paper}'`
  })
}

function ordered(): Part[] {
  const done: Part[] = []
  let left = [...book.components]
  while (left.length > 0) {
    const ready = left.filter((part) => part.uses.every((name) => done.some((each) => each.name === name)))
    if (ready.length === 0) throw new Error(`parts use each other in a ring: ${left.map((each) => each.name).join(', ')}`)
    done.push(...ready)
    left = left.filter((part) => !ready.includes(part))
  }
  return done
}

function check(): void {
  const files = readdirSync(path.join(web, 'parts')).map((each) => `parts/${each}`)
  const tokens = (JSON.parse(readFileSync(path.join(web, 'tokens.json'), 'utf8')) as { tokens: string[][] }).tokens.map((each) => each[1])
  const wrong: string[] = []
  for (const file of files) if (!book.components.some((each) => each.file === file)) wrong.push(`${file} is not in design_components.json`)
  for (const part of book.components) {
    const text = readFileSync(path.join(web, part.file), 'utf8')
    const uses = [...text.matchAll(/from '\.\/(\w+)'/g)].map((m) => book.components.find((each) => each.file === `parts/${m[1]}.tsx`)?.name ?? m[1]!)
    if (uses.join() !== part.uses.join()) wrong.push(`${part.name} uses ${uses.join(', ') || 'nothing'}, the list says otherwise`)
    if (!text.includes(`export default function ${part.name}(`)) wrong.push(`${part.file} does not export ${part.name}`)
    if (/#[0-9a-fA-F]{3,8}\b(?!')/.test(text)) wrong.push(`${part.name} writes a colour instead of a token`)
    for (const [, name] of text.matchAll(/var\((--[\w-]+)/g)) if (!name!.endsWith('-') && !tokens.includes(name)) wrong.push(`${part.name} uses ${name}, which is no token`)
    if (part.paper && part.sent !== String(Bun.hash(source(part)))) wrong.push(`${part.name} has changed since it went to Paper`)
  }
  const built = path.resolve(web, '../dist/stamp')
  if (!existsSync(built) || readFileSync(built, 'utf8') !== stamp()) wrong.push('dist is older than web, run tools/build.ts')
  for (const each of wrong) console.error(each)
  if (wrong.length > 0) process.exit(1)
  console.log(`${book.components.length} parts agree with their tokens, their list and Paper`)
}

async function send(): Promise<void> {
  const fileId = process.env.PAPER_FILE
  if (!fileId) throw new Error('PAPER_FILE is not set: it names the design file in Paper')
  await hello()
  for (const part of ordered()) {
    const jsx = source(part)
    const mark = String(Bun.hash(jsx))
    if (part.paper && part.sent === mark) continue
    const said = await call('write_jsx_component', { fileId, jsx, ...(part.paper ? { componentId: part.paper } : {}) })
    const id = said.match(/"id":\s*"(C[\w]+)"/)?.[1] ?? part.paper
    if (!id) throw new Error(`no component id for ${part.name}: ${said.slice(0, 400)}`)
    if (!part.paper) await call('set_component_link', { fileId, componentId: id, link: { exportName: 'default', filePath: `crates/app/web/${part.file}` } })
    part.paper = id
    part.sent = mark
    writeFileSync(manifest, `${JSON.stringify(book, null, 2)}\n`)
    console.log(part.name, id)
  }
}

if (import.meta.main) await (process.argv[2] === 'check' ? check() : send())
