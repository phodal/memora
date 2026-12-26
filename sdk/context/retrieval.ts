import { createHash, randomUUID } from "node:crypto"
import { ContextError, type Engine, type LocalResult } from "./native.js"

export interface SourceRecord {
  recordId: string
  kind: string
  text: string
  url?: string
  metadata?: Record<string, string | number | null>
}

export interface SourceSnapshot {
  sourceId: string
  records: SourceRecord[]
  additions?: [string, string][]
  cursor?: string
}

export interface SourceDelta extends SourceSnapshot {
  /** IDs removed since the supplied cursor. Records are upserts. */
  deleted: string[]
}

export interface ContextSource {
  readonly repository?: string
  /** Stable identity including account, scope and filters. Required for disk caching. */
  readonly cacheKey?: string
  authorize?(signal: AbortSignal): Promise<boolean>
  load(signal: AbortSignal): Promise<SourceSnapshot>
  sync?(signal: AbortSignal, previous: SourceSnapshot): Promise<SourceSnapshot | SourceDelta>
}

export interface SourceRef {
    sourceId: string
    recordId: string
    revision: string
    anchor?: { start: number; end: number }
}

export interface ContextItem {
  sourceAlias: string
  ref: SourceRef
  kind: string
  excerpt: string
  handle: string
  url?: string
  metadata?: SourceRecord["metadata"]
  via: "worktree" | "matched_change" | "record"
}

/** Wire compatibility for consumers of the original SDK. */
export type Evidence = ContextItem

export interface Query {
  expectedVersion?: Record<string, { head: string | null } | { generation: string }>
  query: string
  sources?: string[]
  kinds?: string[]
  symbols?: string[]
  files?: string[]
}

export interface TaskQuery extends Query {
  intent?: "what" | "why" | "should" | "auto"
  budgetBytes?: number
  budgetTokens?: number
}

export interface Candidate {
  item: Evidence
  score: number
  locator: { native: string } | { text: string }
}

export function digest(value: string) {
  return createHash("sha256").update(value).digest("hex")
}

export function terms(text: string) {
  const out = new Set<string>()
  // Keep a keyword and its literal together when picking a short preview.
  for (const pair of text.toLowerCase().match(/\b[a-z_][a-z_0-9]* \d+\b/g) ?? []) {
    out.add(pair)
    if (out.size === 8) break
  }
  for (const token of text.toLowerCase().match(/[\p{Script=Han}]+|[\p{L}\p{N}_]+/gu) ?? []) {
    if (/\p{Script=Han}/u.test(token)) {
      for (let i = 0; i + 1 < token.length && out.size < 64; i++) out.add(token.slice(i, i + 2))
    } else if (
      token.length > 1 && !/^(the|to|of|is|in|and|for|how|what|why|can|are)$/.test(token)
    ) {
      out.add(token)
      for (const part of token.split("_")) if (part.length > 2) out.add(part)
    }
    if (out.size >= 64) break
  }
  const keys = [...out].slice(0, 64).filter((k) =>
    !/^(为什|什么|哪里|在哪|测试|本地|实现|tests?|this|that|from)$/.test(k)
  )
  // Navigation instructions often occur verbatim in a README example.
  const specific = keys.filter((k) => !/^(find|implementation)$/.test(k))
  return specific.length ? specific : keys
}

export function match(text: string, keys: string[]) {
  const lower = text.toLowerCase()
  return keys.reduce((n, key) => {
    const pair = key.includes(" ")
    const matched = pair || /^\d+$/.test(key)
      ? new RegExp("(^|[^a-z0-9])" + key + "(?![a-z0-9])").test(lower)
      : lower.includes(key)
    return n + (matched ? (pair ? 12 : Math.min(6, key.length)) : 0)
  }, 0)
}

// Choose a relevant window even when the source is a long generated review.
// Retain the full scoped record only behind its handle.
function excerpt(text: string, keys: string[]) {
  if (text.length <= 760) return text
  let best = 0, score = -1
  for (let i = 0; i < text.length; i += 480) {
    const chunk = text.slice(i, i + 650)
    const n = match(chunk, keys) +
      Math.min(3, (chunk.match(/\b(assert\w*|expect)\s*!?\(/g) ?? []).length) * 0.5
    if (n > score) {
      best = i
      score = n
    }
  }
  return (best ? "…" : "") + text.slice(best, best + 760).toWellFormed() +
    (best + 760 < text.length ? "…" : "")
}

export function external(
  alias: string,
  sourceId: string,
  record: SourceRecord,
  keys: string[],
): Candidate {
  const preview = record.text.replace(/<!--[^\n]*?-->/g, " ").replace(
    /<\/?(?:picture|source|img|details|summary|sub|sup|br)\b[^>]*>/gi,
    " ",
  ).trim()
  const relevance = match(preview, keys)
  const score = relevance + (relevance && record.kind === "review_comment" ? 1 : 0)
  return {
    score,
    locator: { text: record.text },
    item: {
      sourceAlias: alias,
      kind: record.kind,
      via: "record",
      handle: randomUUID(),
      ref: { sourceId, recordId: record.recordId, revision: digest(JSON.stringify(record)) },
      excerpt: excerpt(preview, keys),
      url: record.url,
      metadata: structuredClone(record.metadata),
    },
  }
}

export function local(
  alias: string,
  sourceId: string,
  result: LocalResult,
  keys: string[],
  paths: Set<string>,
): Candidate[] {
  return result.hits.map<Candidate>(({ path, span, kind, addition }, index) => {
    const overlap = match(span.text, keys) + match(path, keys)
    const score = overlap + (addition && overlap ? 4 : 0) +
      (paths.has(path) ? 2 : 0) + 1 / (1 + index)
    return {
      score,
      locator: { native: span.handle },
      item: {
        sourceAlias: alias,
        kind,
        via: addition ? "matched_change" : "worktree",
        handle: randomUUID(),
        ref: {
          sourceId,
          recordId: path,
          revision: digest(JSON.stringify([result.head, span.text])),
          anchor: { start: span.start, end: span.end },
        },
        excerpt: excerpt(span.text, keys),
      },
    }
  }).filter((c) => c.item.via !== "matched_change" || c.score > 1 || keys.length === 0)
}

// Round-robin the best result per source first. Once each source has a
// representative, keep the highest ranking remaining ranges. Avoid repeats.
export function rank(pool: Candidate[], query: Query, intent?: string) {
  // The native planner can include related definitions with no direct word
  // match. Suppress them when a literal identifier has no hit anywhere.
  if (
    /^[a-zA-Z_][a-zA-Z0-9_]*$/.test(query.query) &&
    !pool.some((c) => c.score > 1) && !query.files && !query.symbols
  ) return []
  const candidates = pool.filter((c) => !query.kinds || query.kinds.includes(c.item.kind))
  candidates.sort((a, b) => b.score - a.score)
  const promoted = new Map<string, Candidate>()
  const rest: Candidate[] = []
  const intervals = new Map<string, { start: number; end: number }[]>()
  for (const candidate of candidates) {
    const { ref, sourceAlias, kind } = candidate.item
    if (ref.anchor) {
      const span = ref.anchor
      const path = JSON.stringify([ref.sourceId, ref.recordId])
      const seen = intervals.get(path) ?? []
      if (seen.some((r) => r.start <= span.end && r.end >= span.start)) continue
      seen.push(span)
      intervals.set(path, seen)
    }
    const key = kind === "test_change" && /测试|回归|\btests?\b|regression/i.test(query.query)
      ? sourceAlias + "/changes"
      : sourceAlias
    if (intent && !promoted.has(key)) promoted.set(key, candidate)
    else rest.push(candidate)
  }
  const order = [...promoted.values()].sort((a, b) => {
    const change = Number(a.item.kind === "test_change") - Number(b.item.kind === "test_change")
    if (change) return change
    const local = Number("native" in b.locator) - Number("native" in a.locator)
    return intent === "why" ? -local : local
  })
  return [...order, ...rest]
}

export function bounded(value: number, min: number, max: number) {
  if (!Number.isSafeInteger(value) || value < min || value > max) {
    throw new ContextError("INVALID_ARGUMENT", `Expected an integer in ${min}..${max}`)
  }
  return value
}

export interface Snapshot {
  [alias: string]: { sourceId: string; head?: string | null; generation?: string }
}

export async function assemble(
  engine: Engine,
  candidates: Candidate[],
  query: TaskQuery,
  intent: string,
  snapshot: Snapshot,
  limited: boolean,
) {
  const bytes = bounded(
    query.budgetBytes ?? (query.budgetTokens === undefined ? 8192 : 65536),
    1024,
    65536,
  )
  const tokens = bounded(query.budgetTokens ?? 32768, 512, 32768)
  async function page(n: number) {
    const evidence = candidates.slice(0, n).map((c) => c.item)
    const coverage = {
      limited,
      omitted: candidates.length - n,
      missing: Object.keys(snapshot).filter((a) => !evidence.some((e) => e.sourceAlias === a)),
    }
    const budget = { bytes, tokens, usedBytes: 0, usedTokens: 0 }
    const result = {
      schemaVersion: 1,
      untrusted: true,
      intent,
      snapshot,
      coverage,
      budget,
      evidence,
    }
    for (let i = 0; i < 8; i++) {
      const json = JSON.stringify(result)
      const size = Buffer.byteLength(json)
      if (size > bytes) return
      const count = await engine.request<number>("count", { text: json })
      if (count > tokens) return
      if (size === budget.usedBytes && count === budget.usedTokens) return result
      budget.usedBytes = size
      budget.usedTokens = count
    }
  }
  let low = 0, high = Math.min(128, candidates.length)
  let best = await page(0)
  while (low < high) {
    const mid = Math.ceil((low + high) / 2)
    const next = await page(mid)
    if (next) {
      best = next
      low = mid
    } else high = mid - 1
  }
  if (!best) throw new ContextError("BUDGET_TOO_SMALL", "Metadata exceeds the requested budget")
  return best
}
