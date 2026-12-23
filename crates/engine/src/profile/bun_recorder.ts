import { afterAll, beforeEach } from "bun:test"
import { AsyncLocalStorage } from "node:async_hooks"
import { readFileSync, writeFileSync } from "node:fs"

type Call = { name: string; args: string; result: string; at: string; calls: Call[] }

const CALLS_MAX = 5000
const VALUE_CHARS_MAX = 120
const RECORDING_BYTES_MAX = 8 * 1024
const DEPTH_MAX = 24
const root = `${process.cwd()}/`
const nest = new AsyncLocalStorage<Call>()
const tests: Call[] = []
let count = 0

const show = (value: unknown) => {
    if (typeof value === "function") return "fn"
    const text = Bun.inspect(value, { depth: 2 }).replace(/\n\s*/g, " ")
    return text.length > VALUE_CHARS_MAX ? `${text.slice(0, VALUE_CHARS_MAX)}...` : text
}

const record = (name: string, at: string, args: unknown[], run: () => unknown) => {
    const parent = nest.getStore() ?? tests.at(-1)
    if (!parent || count >= CALLS_MAX) return run()
    count += 1
    const call: Call = { name, args: args.map(show).join(", "), result: "pending", at, calls: [] }
    parent.calls.push(call)
    const returned = (value: unknown) => {
        call.result = show(value)
    }
    const threw = (error: unknown) => {
        call.result = `threw ${show(error instanceof Error ? error.message : error)}`
    }
    try {
        const value = nest.run(call, run)
        if (value instanceof Promise) value.then(returned, threw)
        else returned(value)
        return value
    } catch (error) {
        threw(error)
        throw error
    }
}

const wrap = (name: string, at: string, value: unknown) => {
    if (typeof value !== "function") return value
    if (/^class\b/.test(Function.prototype.toString.call(value))) {
        for (const [key, slot] of Object.entries(Object.getOwnPropertyDescriptors(value.prototype)))
            if (key !== "constructor" && typeof slot.value === "function")
                Object.defineProperty(value.prototype, key, {
                    ...slot,
                    value: wrap(`${name}.${key}`, at, slot.value),
                })
        return value
    }
    return new Proxy(value, {
        apply: (target, self, args) =>
            record(name, at, args, () => Reflect.apply(target, self, args)),
    })
}

const rewrite = (path: string, text: string, loader: "tsx" | "ts") => {
    const names = new Set<string>()
    const code = new Bun.Transpiler({ loader, target: "bun", autoImportJSX: true })
        .transformSync(text)
        .replace(
            /^((?:export )?(?:default )?)(const|let|(?:async )?function\*?|class) (\w+)/gm,
            (_, before, kind, name) => {
                names.add(name)
                return `${before}${kind === "const" ? "let" : kind} ${name}`
            },
        )
    const tail = [...names].map((name) => {
        const start = text.search(new RegExp(`\\b(const|let|function\\*?|class)\\s+${name}\\b`))
        const at = `${path.slice(root.length)}:${text.slice(0, start).split("\n").length}`
        return `${name} = __symbiote_wrap(${JSON.stringify(name)}, ${JSON.stringify(at)}, ${name});`
    })
    return `${code}\n${tail.join("\n")}\n`
}

const lines = (calls: Call[], depth: number, depth_max: number): string[] => {
    const out: string[] = []
    const seen = new Map<string, number>()
    for (const call of calls) {
        if (call.result === "undefined" && call.calls.length === 0) continue
        const text = `${"  ".repeat(depth)}${call.name}(${call.args}) -> ${call.result}  ${call.at}`
        const times = (seen.get(text) ?? 0) + 1
        seen.set(text, times)
        if (times > 1) continue
        out.push(text)
        if (depth < depth_max) out.push(...lines(call.calls, depth + 1, depth_max))
    }
    return out.map((text) => ((seen.get(text) ?? 1) > 1 ? `${text}  x${seen.get(text)}` : text))
}

const render = (test: Call, bytes_max: number) => {
    for (let depth = DEPTH_MAX; depth > 0; depth -= 1) {
        const text = [test.name, ...lines(test.calls, 1, depth)].join("\n")
        if (Buffer.byteLength(text) <= bytes_max) return text
    }
    const kept = [test.name]
    let left = bytes_max - test.name.length
    for (const line of lines(test.calls, 1, 1)) {
        left -= Buffer.byteLength(line) + 1
        if (left < 0) break
        kept.push(line)
    }
    return kept.join("\n")
}

const report = () => {
    const share = Math.floor(RECORDING_BYTES_MAX / tests.length) - 1
    return tests.map((test) => render(test, share)).join("\n")
}

Object.assign(globalThis, { __symbiote_wrap: wrap })
Bun.plugin({
    name: "symbiote-recorder",
    setup: (build) => {
        build.onLoad({ filter: /\.[cm]?[jt]sx?$/ }, ({ path }) => {
            const text = readFileSync(path, "utf8")
            const loader = path.endsWith("x") ? "tsx" : "ts"
            const own = path.startsWith(root) && !path.includes("/node_modules/")
            const recorded = own && !text.includes("bun:test")
            return { contents: recorded ? rewrite(path, text, loader) : text, loader }
        })
    },
})
beforeEach(() => {
    tests.push({ name: `test ${tests.length + 1}`, args: "", result: "", at: "", calls: [] })
})
afterAll(() => writeFileSync(process.env.SYMBIOTE_RECORDING ?? "/dev/null", report()))
