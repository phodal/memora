import { SourceState } from "./sources.js"
import { resolve } from "node:path"
import { realpath } from "node:fs/promises"
import { assertCacheOutsideWorktrees, ContextError, Engine, type LocalResult } from "./native.js"
import {
  assemble,
  bounded,
  type Candidate,
  type ContextSource,
  digest,
  type Evidence,
  external,
  local,
  match,
  type Query,
  rank,
  type Snapshot,
  type TaskQuery,
  terms,
} from "./retrieval.js"

export { ContextError } from "./native.js"
export type {
  ContextSource,
  SourceRef,
  ContextItem,
  Evidence,
  Query,
  Snapshot,
  SourceDelta,
  SourceSnapshot,
  SourceRecord,
  TaskQuery,
} from "./retrieval.js"


type SearchQuery = Query & { limit?: number }
export interface LocalSearchStatus {
  state: "not_ready" | "ready" | "stale"
  refreshing: boolean
  generation: string | null
  lexical: boolean
  graph: boolean
  queryEncoder: "disabled"
  pendingBodies: 0
  scanned: number
  total: number
  reason: "head_changed" | "refresh_failed" | "cancelled" | null
  coverage: {
    files: number
    skipped: number
    parsed: number
    updated: number
    reused: number
    removed: number
  } | null
}
interface Preparation {
  controller: AbortController
  work: Promise<LocalSearchStatus>
  waiters: number
}
export interface WorkspaceOptions {
  index?: { directory: string; scope?: string }
  root: string
  repositories?: Record<string, string>
  cacheDir?: string
  sources?: Record<string, ContextSource>
  signal?: AbortSignal
}
export interface ReadRequest {
  handle: string
  offset?: number
  maxBytes?: number
}
export type ContextReader = Pick<WorkspaceContext, "search" | "assemble" | "status" | "read">
type Saved = Pick<Candidate, "locator"> & { alias: string; ref: Evidence["ref"] }
type EngineStatus = {
  head: string | null
  search: LocalSearchStatus
  protocol?: number
}

function fail(message: string): never {
  throw new ContextError("INVALID_ARGUMENT", message)
}

// Only a structured status may trigger snapshot deletion. Never guess an
// HTTP status from an error message: a destructive action needs typed data.
function statusOf(error: unknown) {
  if (typeof error === "object" && error && "status" in error) {
    const status = Number((error as { status: unknown }).status)
    if (Number.isInteger(status)) return status
  }
  return undefined
}

function revoked(error: unknown) {
  if (error instanceof ContextError && error.code === "ACCESS_DENIED") return true
  // Rate limiting (429, or 403 flagged by the connector) is transient:
  // keep the snapshot and its ETags instead of treating it as revocation.
  if (typeof error === "object" && error && "rateLimited" in error &&
    (error as { rateLimited: unknown }).rateLimited === true) return false
  const status = statusOf(error)
  return status === 401 || status === 403 || status === 404
}

function normalize<T extends Query>(input: string | T): T {
  const opt = typeof input === "string" ? { query: input } as T : structuredClone(input)
  if (typeof opt?.query !== "string" || !opt.query.trim() || Buffer.byteLength(opt.query) > 4096) {
    fail("Invalid query")
  }
  for (const key of ["files", "symbols", "kinds", "sources"] as const) {
    const values = opt[key]
    if (
      values !== undefined && (!Array.isArray(values) || !values.length || values.length > 64 ||
        values.some((v) => typeof v !== "string" || !v.trim() || v.length > 1024))
    ) fail("Invalid " + key)
  }
  return opt
}

export class WorkspaceContext {
  readonly #engine: Engine
  readonly #sources = new Map<string, SourceState>()
  readonly #repos = new Map<string, { engine: Engine; sourceId: string }>()
  readonly #handles = new Map<string, Saved>()
  readonly #localId: string
  #closed = false
  #preparing?: Preparation
  #queue: Promise<unknown> = Promise.resolve()
  readonly reader: ContextReader

  private constructor(root: string, index?: WorkspaceOptions["index"]) {
    this.#localId = "worktree:" + digest(root)
    if (
      index && (typeof index.directory !== "string" || !index.directory.trim() ||
        (index.scope !== undefined && (typeof index.scope !== "string" || !index.scope.trim())))
    ) {
      fail("Invalid index directory or scope")
    }
    this.#engine = new Engine(
      root,
      index && {
        directory: resolve(index.directory),
        scope: digest(index.scope ?? "local"),
      },
    )
    this.#repos.set("local", { engine: this.#engine, sourceId: this.#localId })
    this.reader = Object.freeze({
      search: this.search.bind(this),
      assemble: this.assemble.bind(this),
      status: this.status.bind(this),
      read: this.read.bind(this),
    })
  }

  static async open(
    {
      root,
      index,
      repositories = {},
      cacheDir,
      sources = {},
      signal = AbortSignal.timeout(120000),
    }: WorkspaceOptions,
  ) {
    signal.throwIfAborted()
    const path = await realpath(root)
    const ctx = new WorkspaceContext(path, index)
    try {
      function validate(alias: string) {
        if (!/^[a-zA-Z][\w-]{0,63}$/.test(alias) || alias in Object.prototype ||
          ctx.#repos.has(alias)) fail("Invalid or reserved alias: " + alias)
      }
      const paths = new Set([path])
      if (Object.keys(repositories).length > 15) fail("Too many repositories")
      for (const [alias, dir] of Object.entries(repositories)) {
        validate(alias)
        signal.throwIfAborted()
        const location = await realpath(dir)
        if (paths.has(location)) fail("Duplicate repository")
        paths.add(location)
        ctx.#repos.set(alias, { engine: new Engine(location), sourceId: "worktree:" + digest(location) })
      }
      const roots = [...paths]
      if (cacheDir) await assertCacheOutsideWorktrees(cacheDir, roots)
      await ctx.status()
      for (const [alias, source] of Object.entries(sources)) {
        validate(alias)
        ctx.#sources.set(alias, new SourceState(alias, source, path, cacheDir, roots))
      }
      await ctx.sync(undefined, signal)
      return ctx
    } catch (error) {
      await ctx.close()
      throw error
    }
  }

  #active() {
    if (this.#closed) throw new ContextError("CLOSED", "Workspace closed")
  }

  #names() {
    return [...this.#repos.keys(), ...this.#sources.keys()]
  }

  async #engineStatus(engine: Engine) {
    const status = await engine.request<EngineStatus>("status")
    if (status.protocol !== 1) {
      throw new ContextError(
        "ENGINE_VERSION",
        "The SDK and native Memora package must match version. This SDK requires protocol 1 with id-correlated responses.",
      )
    }
    return status
  }

  async #access(state: SourceState, signal: AbortSignal, refresh = false) {
    const old = state.data?.generation
    try {
      if (refresh) {
        const ids = new Set([...this.#repos.values()].map((r) => r.sourceId))
        for (const other of this.#sources.values()) {
          if (other !== state && other.data) ids.add(other.data.sourceId)
        }
        await state.refresh(signal, ids)
      } else {
        if (!state.data) throw new Error("Source unavailable, sync required")
        await state.authorize(signal)
      }
      this.#active()
      return state.data!
    } catch (error) {
      if (revoked(error)) {
        await state.invalidate()
        throw new ContextError("ACCESS_DENIED", state.alias + ": source access revoked", state.alias)
      }
      if (error instanceof ContextError) {
        throw new ContextError(error.code, state.alias + ": " + error.message, state.alias)
      }
      const detail = error instanceof Error ? error.message : "source unavailable"
      throw new ContextError("SOURCE_UNAVAILABLE", state.alias + ": " + detail, state.alias)
    } finally {
      if (!state.data || old !== state.data.generation) {
        for (const [handle, saved] of this.#handles) {
          if (saved.alias === state.alias) this.#handles.delete(handle)
        }
      }
    }
  }

  sync(alias?: string, signal = AbortSignal.timeout(120000)) {
    return this.#serial(async () => {
      this.#active()
      const snapshot: Snapshot = {}
      for (const name of alias === undefined ? this.#sources.keys() : [alias]) {
        const state = this.#sources.get(name)
        if (!state) fail("Unknown external source")
        const { sourceId, generation } = await this.#access(state, signal, true)
        snapshot[name] = { sourceId, generation }
      }
      return snapshot
    })
  }

  async #snapshot(selected: string[]): Promise<Snapshot> {
    this.#active()
    const snapshot: Snapshot = {}
    for (const name of new Set(selected)) {
      const repo = this.#repos.get(name)
      if (repo) {
        const { head } = await this.#engineStatus(repo.engine)
        snapshot[name] = { sourceId: repo.sourceId, head }
      } else {
        const state = this.#sources.get(name)
        if (!state) fail("Unknown source: " + name)
        const scope = await this.#access(state, AbortSignal.timeout(30000))
        snapshot[name] = { sourceId: scope.sourceId, generation: scope.generation }
      }
    }
    return snapshot
  }

  async status() {
    this.#active()
    const local = await this.#engineStatus(this.#engine)
    const snapshot: Snapshot = {
      local: { sourceId: this.#localId, head: local.head },
      ...await this.#snapshot([...this.#repos.keys()].filter((name) => name !== "local")),
      ...await this.#snapshot([...this.#sources.keys()]),
    }
    return { snapshot, ready: true, sources: { local: { search: local.search } } }
  }

  // The host owns warmup. Dropping one caller must not cancel another caller's work.
  async prepare(
    { until = "LEXICAL_READY", signal }: { until?: "LEXICAL_READY"; signal?: AbortSignal } = {},
  ): Promise<LocalSearchStatus> {
    this.#active()
    if (until !== "LEXICAL_READY") fail("Unsupported search capability")
    signal?.throwIfAborted()
    if (!this.#preparing) {
      const controller = new AbortController()
      const work = this.#engine.request<LocalSearchStatus>("prepare", {}, controller.signal)
      this.#preparing = {
        controller,
        waiters: 0,
        work: work.finally(() => {
          if (this.#preparing?.controller === controller) this.#preparing = undefined
        }),
      }
    }
    const group = this.#preparing
    group.waiters++
    let cancel: (() => void) | undefined
    try {
      if (!signal) return await group.work
      return await new Promise<LocalSearchStatus>((resolve, reject) => {
        cancel = () => reject(signal.reason)
        signal.addEventListener("abort", cancel, { once: true })
        group.work.then(resolve, reject)
      })
    } finally {
      if (cancel) signal?.removeEventListener("abort", cancel)
      if (--group.waiters === 0 && group === this.#preparing) {
        this.#preparing = undefined
        group.controller.abort()
      }
    }
  }

  // Keep handle issuance and final budget selection ordered across async clients.
  #serial<T>(fn: () => Promise<T>): Promise<T> {
    const task = this.#queue.then(fn)
    this.#queue = task.catch(() => {})
    return task
  }

  async #retrieve(query: TaskQuery, intent?: string) {
    const selected = query.sources ?? this.#names()
    const snapshot = await this.#snapshot(selected)
    for (const [name, expected] of Object.entries(query.expectedVersion ?? {})) {
      if (!Object.hasOwn(snapshot, name)) fail("Version outside query scope")
      const version = snapshot[name]
      if (
        this.#repos.has(name)
          ? ("head" in expected ? version.head !== expected.head : !("generation" in expected))
          : !("generation" in expected && version.generation === expected.generation)
      ) {
        throw new ContextError("STALE_VERSION", "Version mismatch: " + name, name)
      }
    }
    const pool: Candidate[] = []
    const keys = terms([query.query, ...query.symbols ?? [], ...query.files ?? []].join(" "))
    const hints: [string, string][] = []
    for (const [name, state] of this.#sources) {
      if (!selected.includes(name)) continue
      const source = state.data!
      for (const record of source.records) {
        if (query.kinds && !query.kinds.includes(record.kind)) continue
        const candidate = external(name, source.sourceId, record, keys)
        if (
          candidate.score > 0 || (intent && record.kind === "pull_request" &&
            (/\b(pr|pull request)\b|评审|这次修改|变更/i.test(query.query) || keys.length === 0))
        ) pool.push(candidate)
      }
      for (const hint of source.additions ?? []) hints.push(hint)
    }
    let limited = false
    for (const [alias, repo] of this.#repos) {
      if (!snapshot[alias]) continue
      const scoped = alias === "local" ? hints : []
      const additions = scoped.map((pair) => ({ pair, score: match(pair[1], keys) }))
        .sort((a, b) => b.score - a.score).slice(0, 32).map((c) => c.pair)
      const text = [query.query, ...query.symbols ?? [], ...query.files ?? []].join(" ")
      const result = await repo.engine.request<LocalResult>("query", { query: text, additions, stage: intent !== undefined })
      if (result.head !== snapshot[alias].head) {
        throw new ContextError("STALE_VERSION", "HEAD changed", alias)
      }
      // Compare the actual verified inputs, including same-HEAD working-tree edits.
      const expected = query.expectedVersion?.[alias]
      if (expected && "generation" in expected && expected.generation !== result.generation) {
        throw new ContextError("STALE_VERSION", "Index generation changed", alias)
      }
      snapshot[alias].generation = result.generation
      limited ||= result.limited || scoped.length > additions.length
      pool.push(...local(alias, repo.sourceId, result, keys, new Set(query.files ?? [])))
    }
    if (this.#repos.size > 1) {
      for (const [alias, repo] of this.#repos) {
        if (!snapshot[alias]) continue
        const { head } = await this.#engineStatus(repo.engine)
        if (head !== snapshot[alias].head) throw new ContextError("STALE_VERSION", "HEAD changed", alias)
      }
    }
    return { snapshot, candidates: rank(pool, query, intent), limited }
  }

  #issue(candidates: Candidate[], count: number) {
    this.#active()
    for (const { item, locator } of candidates.slice(0, count)) {
      this.#handles.set(item.handle, { alias: item.sourceAlias, ref: structuredClone(item.ref), locator })
    }
    while (this.#handles.size > 256) this.#handles.delete(this.#handles.keys().next().value!)
  }

  async search(input: string | SearchQuery) {
    const query = normalize(input)
    const limit = bounded(query.limit ?? 10, 1, 100)
    return this.#serial(async () => {
      const { snapshot, candidates, limited } = await this.#retrieve(query)
      const hits = candidates.slice(0, limit).map((c) => c.item)
      this.#issue(candidates, hits.length)
      return {
        schemaVersion: 1,
        untrusted: true,
        snapshot,
        hits,
        coverage: { limited, omitted: candidates.length - hits.length },
      }
    })
  }

  assemble(input: string | TaskQuery) {
    return this.#task(input, true)
  }

  /** Same selection and metering. Preview handles are deliberately not issued. */
  preview(input: string | TaskQuery) {
    return this.#task(input, false)
  }

  async #task(input: string | TaskQuery, deliver: boolean) {
    const query = normalize(input)
    let intent = query.intent ?? "auto"
    if (!["auto", "what", "why", "should"].includes(intent)) fail("Invalid intent")
    if (intent === "auto") {
      intent = /为什么|为何|\bwhy\b/i.test(query.query)
        ? "why"
        : /应该|规范|\bshould\b/i.test(query.query)
        ? "should"
        : "what"
    }
    return this.#serial(async () => {
      const { snapshot, candidates, limited } = await this.#retrieve(query, intent)
      const task = await assemble(this.#engine, candidates, query, intent, snapshot, limited)
      // External authorization can change while the native engine prices excerpts.
      const current = await this.#snapshot(Object.keys(snapshot))
      for (const [name, version] of Object.entries(current)) {
        if (version.sourceId !== snapshot[name].sourceId ||
          (this.#repos.has(name) ? version.head !== snapshot[name].head :
            version.generation !== snapshot[name].generation)) {
          throw new ContextError("STALE_VERSION", "Source changed during assembly", name)
        }
      }
      // Native queries stay isolated until the final selection has been priced.
      for (const [alias, repo] of this.#repos) {
        if (!snapshot[alias]) continue
        const handles = candidates.slice(0, task.evidence.length).flatMap(({ item, locator }) =>
          item.sourceAlias === alias && "native" in locator ? [locator.native] : [])
        try {
          await repo.engine.request("finish", { handles, deliver })
        } catch {
          throw new ContextError("STALE_VERSION", "Selected source changed", alias)
        }
      }
      if (deliver) this.#issue(candidates, task.evidence.length)
      return task
    })
  }

  read(request: ReadRequest) {
    return this.#serial(() => this.#read(request))
  }

  async #read({ handle, offset = 0, maxBytes = 8192 }: ReadRequest) {
    this.#active()
    bounded(maxBytes, 4, 65536)
    bounded(offset, 0, Number.MAX_SAFE_INTEGER)
    const saved = this.#handles.get(handle)
    if (!saved) throw new ContextError("HANDLE_EXPIRED", "Unknown or expired handle")
    const ref = structuredClone(saved.ref)
    if ("native" in saved.locator) {
      const slice = await this.#repos.get(saved.alias)!.engine.request<{ text: string; next_offset: number | null }>(
        "read",
        {
          handle: saved.locator.native,
          offset,
          bytes: maxBytes,
        },
      )
      return { ref, text: slice.text, nextOffset: slice.next_offset ?? undefined }
    }
    await this.#access(this.#sources.get(saved.alias)!, AbortSignal.timeout(30000))
    const data = Buffer.from(saved.locator.text)
    if (offset > data.length || (data[offset] & 192) === 128) fail("Invalid UTF-8 offset")
    let end = Math.min(offset + maxBytes, data.length)
    while (end < data.length && (data[end] & 192) === 128) end--
    return {
      ref,
      text: data.toString("utf8", offset, end),
      nextOffset: end < data.length ? end : undefined,
    }
  }

  async close() {
    this.#closed = true
    this.#preparing?.controller.abort()
    await this.#queue
    this.#handles.clear()
    this.#sources.clear()
    await Promise.all([...this.#repos.values()].map((r) => r.engine.close()))
  }
  [Symbol.asyncDispose]() {
    return this.close()
  }
}
