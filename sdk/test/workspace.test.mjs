import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { createHash, randomUUID } from "node:crypto"
import { chmodSync, existsSync, mkdtempSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { ContextError, WorkspaceContext } from "@phodal/memora-sdk"
import { githubPullRequest } from "@phodal/memora-connectors/github"

const code = "export function refundFee(amount) {\n  return amount + 17\n}"
const query = "Why refundFee?"
const record = {
  recordId: "note/1",
  kind: "review_comment",
  text: "退款🙂 refundFee changed because rounding matters.",
}
function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), "memora sdk "))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  const git = (...args) => execFileSync("git", ["-C", root, ...args])
  git("init", "-q")
  git("remote", "add", "origin", "git@github.com:example/refunds.git")
  const write = (name, text) => writeFileSync(join(root, name), text)
  write("fee.ts", code)
  write("private.ts", code + "\n// password=hidden")
  write("untracked.ts", code)
  git("add", "fee.ts", "private.ts")
  git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "init")
  return { root, write, git }
}
const source = {
  load: async () => ({
    sourceId: "test:refund",
    records: [record],
    additions: [["fee.ts", code], ["private.ts", code], ["untracked.ts", code], [
      "../outside.ts",
      code,
    ]],
  }),
}
const sources = { pr: source }

test("joint assembly, metering, version checks, read boundaries and invalidation", async (t) => {
  const { root, write } = fixture(t)
  const ctx = await WorkspaceContext.open({ root, sources })
  t.after(() => ctx.close())
  const task = await ctx.assemble({ query, budgetBytes: 3500, budgetTokens: 900 })
  assert.equal(task.intent, "why")
  assert.equal(task.budget.usedBytes, Buffer.byteLength(JSON.stringify(task)))
  assert.ok(task.budget.usedBytes <= 3500 && task.budget.usedTokens <= 900)
  assert.deepEqual(task.coverage.missing, [])
  assert.equal(task.evidence[0].sourceAlias, "pr")
  const local = task.evidence.find((e) => e.sourceAlias === "local")
  assert.equal(local.via, "matched_change")
  assert.equal(local.ref.recordId, "fee.ts")
  assert.equal((await ctx.reader.read(local)).text, code)
  const comment = task.evidence[0]
  const first = await ctx.read({ handle: comment.handle, maxBytes: 7 })
  assert.equal(first.text, "退款")
  assert.equal(
    (await ctx.read({ handle: comment.handle, offset: first.nextOffset })).text,
    "🙂 refundFee changed because rounding matters.",
  )
  await assert.rejects(ctx.read({ handle: comment.handle, offset: 7 }), {
    code: "INVALID_ARGUMENT",
  })
  await assert.rejects(ctx.assemble({ query, expectedVersion: { local: { head: "000" } } }), {
    code: "STALE_VERSION",
  })
  await assert.rejects(ctx.assemble({ query, expectedVersion: { pr: { generation: "old" } } }), {
    code: "STALE_VERSION",
  })
  const hits = (await ctx.search(query)).hits
  assert.ok(hits.every((h) => ["note/1", "fee.ts", "private.ts"].includes(h.ref.recordId)))
  const privateHit = hits.find((h) => h.ref.recordId === "private.ts")
  assert.ok(privateHit)
  assert.ok(!privateHit.excerpt.includes("password=hidden"))
  const privateText = (await ctx.read(privateHit)).text
  assert.ok(!privateText.includes("password=hidden"))
  assert.ok(
    (await ctx.search({ query, sources: ["local"] })).hits.every((e) => e.sourceAlias === "local"),
  )
  write("fee.ts", code.replace("17", "18"))
  await assert.rejects(ctx.read(local), { code: "STALE_VERSION" })
  await ctx.close()
  await assert.rejects(ctx.read(comment), { code: "CLOSED" })
  await assert.rejects(ctx.reader.search(query), { code: "CLOSED" })
})

test("the changed code and its exact numeric constraint outrank an example prompt", async (t) => {
  const { root, write, git } = fixture(t)
  const prompt = "Why filter before OFFSET 40? Find the implementation and tests."
  const block = [
    "// Filter before applying an offset to the query.",
    ...Array.from({ length: 28 }, (_, i) => "// Exclude archived entries from group " + i),
    'export const sql = "SELECT id FROM orders OFFSET 40"',
  ].join("\n")
  write("fee.ts", block)
  write("README.md", prompt)
  git("add", "README.md")
  const pr = {
    load: async () => ({
      sourceId: "test:orders",
      additions: [["fee.ts", block]],
      records: [{ ...record, text: "Filter before OFFSET 40 to avoid incorrect pagination." }],
    }),
  }
  await using ctx = await WorkspaceContext.open({ root, sources: { pr } })
  const task = await ctx.assemble(prompt)
  const first = task.evidence.find((e) => e.sourceAlias === "local")
  assert.equal(first.via, "matched_change")
  assert.match(first.excerpt, /OFFSET 40/)
})

test("filters and handles cannot cross workspaces or expand scope", async (t) => {
  const { root } = fixture(t)
  await using ctx = await WorkspaceContext.open({ root, sources })
  await using second = await WorkspaceContext.open({ root })
  const { hits } = await ctx.search({ query, sources: ["pr"] })
  assert.equal(hits.length, 1)
  await assert.rejects(second.read(hits[0]), { code: "HANDLE_EXPIRED" })
  await assert.rejects(ctx.search({ query, sources: [] }), { code: "INVALID_ARGUMENT" })
  await assert.rejects(ctx.search({ query, sources: ["unknown"] }), { code: "INVALID_ARGUMENT" })
  assert.deepEqual((await ctx.search({ query, kinds: ["missing"] })).hits, [])
  assert.deepEqual((await ctx.search("unseenSymbol3915367")).hits, [])
  assert.ok((await second.search("refundFee")).hits.length)
  assert.equal(ctx.reader.close, undefined)
})

test("invalid or unavailable required sources reject open", async (t) => {
  const { root } = fixture(t)
  let calls = 0
  const fail = {
    load: async () => {
      calls++
      throw new Error("not authorized")
    },
  }
  await assert.rejects(WorkspaceContext.open({ root, sources: { pr: fail } }), {
    code: "SOURCE_UNAVAILABLE",
    source: "pr",
  })
  await assert.rejects(
    WorkspaceContext.open({
      root,
      sources: { pr: { repository: "github.com/test/other", load: fail.load } },
    }),
    (err) => err instanceof ContextError && err.code === "REPOSITORY_MISMATCH",
  )
  assert.equal(calls, 1)
  await assert.rejects(WorkspaceContext.open({ root, sources: { local: source } }), {
    code: "INVALID_ARGUMENT",
  })
})

test("public connector, pagination, query reuse and exact PR patch matching", async (t) => {
  const { root } = fixture(t)
  let requests = 0
  t.mock.method(globalThis, "fetch", async (url) => {
    requests++
    const item = {
      id: 1,
      html_url: "https://github.com/example/refunds/pull/42",
      body: "refundFee",
    }
    if (url.includes("/files?")) {
      const patch = "+def test_refund():\n+    assert refundFee(0) == 17"
      return Response.json([
        { filename: "fee.ts", patch: code.split("\n").map((l) => "+" + l).join("\n") },
        { filename: "test_refund.py", patch },
        { filename: "billing/test_refund.py", patch },
        { filename: "billing/test_data/refund.py", patch },
      ])
    }
    if (url.includes("/comments?")) return Response.json([])
    if (url.includes("/reviews?")) {
      return Response.json(
        Array.from(
          { length: url.endsWith("page=1") ? 100 : 1 },
          (_, i) => ({ ...item, id: requests * 100 + i }),
        ),
      )
    }
    return Response.json({
      ...item,
      base: { repo: { id: 1 }, sha: "base" },
      head: { sha: "head" },
      comments: 0,
      review_comments: 0,
      changed_files: 4,
    })
  })
  await using ctx = await WorkspaceContext.open({
    root,
    sources: { pr: githubPullRequest("https://github.com/example/refunds/pull/42") },
  })
  const count = requests
  assert.equal(count, 7)
  const answer = await ctx.assemble("refundFee")
  assert.ok(answer.evidence.some((item) => item.via === "matched_change"))
  const changes = await ctx.search({ query, sources: ["pr"], kinds: ["test_change"] })
  assert.deepEqual(changes.hits.map((item) => item.metadata.path).sort(), [
    "billing/test_refund.py",
    "test_refund.py",
  ])
  assert.equal(
    (await ctx.search({ query, sources: ["pr"], kinds: ["review"], limit: 100 })).hits.length,
    100,
  )
  assert.equal(requests, count)
})

test("two roots with identical paths keep distinct reads, budgets and versions", async (t) => {
  const { root } = fixture(t)
  const other = fixture(t)
  other.write("fee.ts", code.replace("17", "81"))
  await using ctx = await WorkspaceContext.open({ root, repositories: { lib: other.root } })
  const task = await ctx.assemble({ query: "refundFee", budgetTokens: 900, budgetBytes: 3400 })
  assert.equal(task.budget.usedBytes, Buffer.byteLength(JSON.stringify(task)))
  assert.ok(task.budget.usedTokens <= 900 && task.budget.usedBytes <= 3400)
  assert.deepEqual(task.coverage.missing, [])
  assert.notEqual(task.snapshot.local.sourceId, task.snapshot.lib.sourceId)
  for (const [alias, n] of [["local", 17], ["lib", 81]]) {
    const hit = task.evidence.find((e) => e.sourceAlias === alias)
    assert.equal(hit.ref.recordId, "fee.ts")
    assert.ok((await ctx.read(hit)).text.includes(String(n)))
  }
  const hits = await ctx.search({ query, sources: ["lib"] })
  assert.deepEqual(Object.keys(hits.snapshot), ["lib"])
  assert.ok(hits.hits.length && hits.hits.every((h) => h.sourceAlias === "lib"))
  await assert.rejects(ctx.assemble({ query, expectedVersion: { lib: { head: "bad" } } }), {
    code: "STALE_VERSION",
  })
  await assert.rejects(WorkspaceContext.open({ root, repositories: { copy: root } }), {
    code: "INVALID_ARGUMENT",
  })
})

test("disk resume applies cursors and tombstones, rejects revoked reads and purges cache", async (t) => {
  const { readdirSync, statSync } = await import("node:fs")
  const { root } = fixture(t)
  const cacheDir = mkdtempSync(join(tmpdir(), "memora sync "))
  t.after(() => rmSync(cacheDir, { recursive: true, force: true }))
  let allowed = true, loads = 0
  const cursors = []
  const feed = {
    cacheKey: "account:a",
    authorize: async () => allowed,
    async load() {
      loads++
      return { sourceId: "feed", cursor: "0", records: [record] }
    },
    async sync(signal, previous) {
      cursors.push(previous.cursor)
      return {
        sourceId: "feed",
        cursor: String(Number(previous.cursor) + 1),
        deleted: ["note/1"],
        records: [{ ...record, recordId: "note/2", text: "refundFee revised" }],
      }
    },
  }
  const config = { root, cacheDir, sources: { feed } }
  const first = await WorkspaceContext.open(config)
  const q = { query: "refundFee", sources: ["feed"] }
  const old = (await first.search(q)).hits[0]
  const [_, result] = await Promise.all([first.sync("feed"), first.search(q)])
  assert.deepEqual(result.hits.map((h) => h.ref.recordId), ["note/2"])
  await assert.rejects(first.read(old), { code: "HANDLE_EXPIRED" })
  await first.close()
  const [file] = readdirSync(cacheDir)
  if (process.platform !== "win32") assert.equal(statSync(join(cacheDir, file)).mode & 0o777, 0o600)
  await using ctx = await WorkspaceContext.open(config)
  assert.equal(loads, 1)
  assert.deepEqual(cursors, ["0", "1"])
  const current = (await ctx.search(q)).hits[0]
  assert.equal(current.ref.recordId, "note/2")
  allowed = false
  await assert.rejects(ctx.read(current), { code: "ACCESS_DENIED" })
  assert.deepEqual(readdirSync(cacheDir), [])
  await assert.rejects(ctx.read(current), { code: "HANDLE_EXPIRED" })
  await assert.rejects(ctx.search(q), { code: "SOURCE_UNAVAILABLE" })
  assert.ok((await ctx.search({ query, sources: ["local"] })).hits.length)
  allowed = true
  await ctx.sync("feed")
  assert.equal(loads, 2)
})

test("authenticated PR sync reuses only unchanged pages and rejects denied handles", async (t) => {
  const { root } = fixture(t)
  let allowed = true, reused = 0
  const item = { id: 7, html_url: "https://github.com/example/refunds/pull/7", body: "refundFee" }
  t.mock.method(globalThis, "fetch", async (url, { headers }) => {
    if (!allowed) return new Response(null, { status: 403 })
    if (url.includes("/reviews?")) {
      if (headers["If-None-Match"] === '"v1"') {
        reused++
        return new Response(null, { status: 304 })
      }
      return Response.json([item], { headers: { etag: '"v1"' } })
    }
    return Response.json({
      ...item, head: { sha: "head" }, base: { sha: "base", repo: { id: 2 } },
      comments: 0, review_comments: 0, changed_files: 0,
    })
  })
  const pr = githubPullRequest({
    owner: "example", repo: "refunds", number: 7, token: "fixture", include: ["reviews"],
  })
  await using ctx = await WorkspaceContext.open({ root, sources: { pr } })
  await ctx.sync("pr")
  assert.equal(reused, 1)
  const { hits } = await ctx.search({ query, sources: ["pr"], kinds: ["review"] })
  assert.equal(hits.length, 1)
  allowed = false
  await assert.rejects(ctx.read(hits[0]), { code: "ACCESS_DENIED" })
})

function cache(t) {
  const directory = mkdtempSync(join(tmpdir(), "memora-cache-"))
  t.after(() => rmSync(directory, { recursive: true, force: true }))
  return { directory, scope: "test-tenant" }
}

test("warmup shares one refresh, supports independent cancellation and preserves lazy search", async (t) => {
  const { root } = fixture(t)
  const ctx = await WorkspaceContext.open({ root })
  t.after(() => ctx.close())
  const initial = await ctx.status()
  assert.equal(initial.ready, true)
  assert.equal(initial.sources.local.search.state, "not_ready")
  assert.equal(initial.sources.local.search.coverage, null)
  assert.equal(initial.sources.local.search.queryEncoder, "disabled")
  assert.equal(ctx.reader.prepare, undefined)
  await assert.rejects(ctx.prepare({ until: "HYBRID_PARTIAL" }), { code: "INVALID_ARGUMENT" })
  await assert.rejects(ctx.prepare({ signal: AbortSignal.abort() }), { name: "AbortError" })
  const controller = new AbortController()
  const aborted = ctx.prepare({ signal: controller.signal })
  const a = ctx.prepare({ until: "LEXICAL_READY" })
  const b = ctx.prepare()
  controller.abort()
  await assert.rejects(aborted, { name: "AbortError" })
  const prepared = await a
  assert.deepEqual(await b, prepared)
  assert.equal(prepared.state, "ready")
  assert.equal(prepared.lexical && prepared.graph, true)
  assert.ok(prepared.coverage.parsed > 0)
  assert.equal((await ctx.search(query)).hits[0].ref.recordId, "fee.ts")
  const warm = (await ctx.reader.status()).sources.local.search
  assert.equal(warm.coverage.parsed, 0)
  assert.equal(warm.generation, prepared.generation)
  await ctx.close()
  await assert.rejects(ctx.prepare(), { code: "CLOSED" })
  const lazy = await WorkspaceContext.open({ root })
  t.after(() => lazy.close())
  await lazy.search(query)
  assert.ok((await lazy.status()).sources.local.search.coverage.parsed > 0)
})

test("persistent index rechecks visibility and dirty files, never restores handles", async (t) => {
  const { root, git, write } = fixture(t)
  const index = cache(t)
  const open = async (options = { root, index }) => {
    const ctx = await WorkspaceContext.open(options)
    t.after(() => ctx.close())
    return ctx
  }
  const ctx = await open()
  const first = await ctx.prepare()
  const item = (await ctx.search(query)).hits[0]
  await assert.rejects(open(), { code: "INDEX_IN_USE" })
  const other = await open({ root, index: { ...index, scope: "other" } })
  assert.ok((await other.prepare()).coverage.parsed > 0)
  const linked = join(index.directory, "linked")
  git("worktree", "add", "-q", "--detach", linked)
  const sibling = await open({ root: linked, index })
  assert.ok((await sibling.prepare()).coverage.parsed > 0)
  await ctx.close()
  const next = await open()
  assert.equal((await next.status()).sources.local.search.state, "not_ready")
  await assert.rejects(next.read(item), { code: "HANDLE_EXPIRED" })
  const restored = await next.prepare()
  assert.equal(restored.generation, first.generation)
  assert.equal(restored.coverage.parsed, 0)
  assert.equal(restored.coverage.reused, first.coverage.files)
  write("fee.ts", code.replace("17", "18"))
  const changed = await next.prepare()
  assert.notEqual(changed.generation, first.generation)
  assert.equal(changed.coverage.parsed, 1)
  await assert.rejects(
    next.search({
      query,
      expectedVersion: { local: { generation: first.generation } },
    }),
    { code: "STALE_VERSION" },
  )
  const verified = await next.search({
    query,
    expectedVersion: { local: { generation: changed.generation } },
  })
  assert.equal(verified.snapshot.local.generation, changed.generation)
  const updated = verified.hits[0]
  assert.match((await next.read(updated)).text, /18/)
  write(".gitignore", "fee.ts\n")
  assert.equal((await next.prepare()).coverage.removed, 1)
  const remainingHits = (await next.search(query)).hits
  assert.ok(remainingHits.every((hit) => hit.ref.recordId === "private.ts"))
  assert.ok(remainingHits.length > 0)
  assert.ok(remainingHits.every((hit) => !hit.excerpt.includes("password=hidden")))
  await assert.rejects(next.read(updated))
  write(".gitignore", "")
  assert.equal((await next.prepare()).coverage.updated, 1)
  rmSync(join(root, "fee.ts"))
  assert.equal((await next.prepare()).coverage.removed, 1)
  git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qam", "delete")
  const stale = (await next.status()).sources.local.search
  assert.equal(stale.state, "stale")
  assert.equal(stale.reason, "head_changed")
  assert.equal((await next.prepare()).state, "ready")
})

test("empty Git tree is ready and the last cancelled waiter can retry", async (t) => {
  const { root, git } = fixture(t)
  git("rm", "-q", "fee.ts", "private.ts")
  const ctx = await WorkspaceContext.open({ root })
  t.after(() => ctx.close())
  const controller = new AbortController()
  const pending = ctx.prepare({ signal: controller.signal })
  controller.abort()
  await assert.rejects(pending, { name: "AbortError" })
  const result = await ctx.prepare()
  assert.equal(result.state, "ready")
  assert.equal(result.coverage.files, 0)
  assert.equal(result.reason, null)
  assert.deepEqual((await ctx.search(query)).hits, [])
})

test("refresh errors cannot publish empty coverage or replace a verified generation", async (t) => {
  const { root, write, git } = fixture(t)
  const ctx = await WorkspaceContext.open({ root })
  t.after(() => ctx.close())
  const ready = await ctx.prepare()
  // Git HEAD remains readable, but enumerating tracked files must fail.
  write(".git/index", "invalid index")
  await assert.rejects(ctx.prepare())
  const failed = (await ctx.status()).sources.local.search
  assert.equal(failed.state, "stale")
  assert.equal(failed.reason, "refresh_failed")
  assert.equal(failed.refreshing, false)
  assert.equal(failed.generation, ready.generation)
  assert.deepEqual(failed.coverage, ready.coverage)
  await assert.rejects(ctx.search(query))
  rmSync(join(root, ".git/index"))
  git("read-tree", "HEAD")
  assert.equal((await ctx.prepare()).state, "ready")
})

test("cache cannot be created inside the source tree", async (t) => {
  const { root } = fixture(t)
  const directory = join(root, "cache")
  await assert.rejects(
    WorkspaceContext.open({ root, index: { directory } }),
    /outside the worktree/,
  )
  assert.equal(existsSync(directory), false)
})

function cachedFeed(overrides = {}) {
  return {
    cacheKey: "account:a",
    authorize: async () => true,
    load: async () => ({ sourceId: "feed", cursor: "etag-0", records: [record] }),
    sync: async (_signal, previous) => ({
      sourceId: "feed",
      cursor: previous.cursor,
      records: previous.records,
    }),
    ...overrides,
  }
}

test("transient source errors keep disk snapshots, ETags and handles", async (t) => {
  const { readdirSync } = await import("node:fs")
  const { root } = fixture(t)
  const cacheDir = mkdtempSync(join(tmpdir(), "memora transient "))
  t.after(() => rmSync(cacheDir, { recursive: true, force: true }))
  let mode = "ok"
  const feed = cachedFeed({
    authorize: async () => {
      if (mode === "429") throw Object.assign(new Error("GitHub HTTP 429"), { status: 429 })
      if (mode === "rate403") throw Object.assign(new Error("GitHub HTTP 403"), { status: 403, rateLimited: true })
      if (mode === "message403") throw new Error("GitHub HTTP 403 while reading /pulls/1")
      if (mode === "503") throw Object.assign(new Error("GitHub HTTP 503"), { status: 503 })
      if (mode === "timeout") throw Object.assign(new Error("network timeout"), { name: "TimeoutError" })
      if (mode === "abort") throw Object.assign(new Error("aborted"), { name: "AbortError" })
      return true
    },
  })
  await using ctx = await WorkspaceContext.open({ root, cacheDir, sources: { feed } })
  const q = { query: "refundFee", sources: ["feed"] }
  const hit = (await ctx.search(q)).hits[0]
  const files = readdirSync(cacheDir)
  assert.equal(files.length, 1)
  for (const next of ["429", "rate403", "message403", "503", "timeout", "abort"]) {
    mode = next
    await assert.rejects(ctx.read(hit), { code: "SOURCE_UNAVAILABLE" })
    assert.deepEqual(readdirSync(cacheDir), files)
    assert.equal((await ctx.search({ query, sources: ["local"] })).hits.length > 0, true)
    mode = "ok"
    assert.equal((await ctx.read(hit)).text.includes("refundFee"), true)
  }
})

test("revocation status codes wipe disk snapshots and expire handles", async (t) => {
  const { readdirSync } = await import("node:fs")
  for (const status of [401, 403, 404]) {
    const { root } = fixture(t)
    const cacheDir = mkdtempSync(join(tmpdir(), "memora revoked "))
    t.after(() => rmSync(cacheDir, { recursive: true, force: true }))
    let current = 200
    const feed = cachedFeed({
      authorize: async () => {
        if (current === 200) return true
        throw Object.assign(new Error("GitHub HTTP " + current), { status: current })
      },
    })
    const ctx = await WorkspaceContext.open({ root, cacheDir, sources: { feed } })
    t.after(() => ctx.close())
    const hit = (await ctx.search({ query: "refundFee", sources: ["feed"] })).hits[0]
    assert.equal(readdirSync(cacheDir).length, 1)
    current = status
    await assert.rejects(ctx.read(hit), { code: "ACCESS_DENIED" })
    assert.deepEqual(readdirSync(cacheDir), [])
    await assert.rejects(ctx.read(hit), { code: "HANDLE_EXPIRED" })
  }
})

test("cacheDir inside any worktree is rejected, including from a subdirectory", async (t) => {
  const { mkdirSync } = await import("node:fs")
  const primary = fixture(t)
  const secondary = fixture(t)
  const feed = cachedFeed()
  mkdirSync(join(primary.root, "pkg"))
  primary.write("pkg/keep.ts", code)
  primary.git("add", "pkg/keep.ts")
  primary.git("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "pkg")
  for (const cacheDir of [
    join(primary.root, "cache"),
    join(primary.root, "..cache"),
    join(secondary.root, "cache"),
    primary.root,
  ]) {
    await assert.rejects(
      WorkspaceContext.open({
        root: join(primary.root, "pkg"),
        repositories: { lib: secondary.root },
        cacheDir,
        sources: { feed },
      }),
      /outside every Git worktree/,
    )
    if (cacheDir.endsWith("cache")) assert.equal(existsSync(cacheDir), false)
  }
})

test("token rotation removes the previous plaintext snapshot", async (t) => {
  const { readdirSync } = await import("node:fs")
  const { root } = fixture(t)
  const cacheDir = mkdtempSync(join(tmpdir(), "memora rotate "))
  t.after(() => rmSync(cacheDir, { recursive: true, force: true }))
  const first = await WorkspaceContext.open({
    root, cacheDir, sources: { feed: cachedFeed({ cacheKey: "account:old-token" }) },
  })
  await first.close()
  assert.equal(readdirSync(cacheDir).length, 1)
  const second = await WorkspaceContext.open({
    root, cacheDir, sources: { feed: cachedFeed({ cacheKey: "account:new-token" }) },
  })
  t.after(() => second.close())
  assert.equal(readdirSync(cacheDir).length, 1)
})

function snapshotDigest(value) {
  return createHash("sha256").update(value).digest("hex")
}

function legacySnapshotName(root, alias, repository, cacheKey) {
  return snapshotDigest(JSON.stringify([root, alias, repository, cacheKey])) + ".json"
}

test("upgrade refresh and revocation remove legacy plaintext snapshots", async (t) => {
  const { root } = fixture(t)
  const cacheDir = mkdtempSync(join(tmpdir(), "memora legacy "))
  t.after(() => rmSync(cacheDir, { recursive: true, force: true }))
  const realRoot = realpathSync(root)
  const cacheKey = "account:a"
  const legacy = legacySnapshotName(realRoot, "feed", undefined, cacheKey)
  writeFileSync(join(cacheDir, legacy), JSON.stringify({ leftover: true }))
  const first = await WorkspaceContext.open({
    root, cacheDir, sources: { feed: cachedFeed({ cacheKey }) },
  })
  await first.close()
  assert.equal(readdirSync(cacheDir).includes(legacy), false)
  assert.equal(readdirSync(cacheDir).length, 1)

  let allowed = true
  const feed = cachedFeed({
    cacheKey,
    authorize: async () => allowed,
  })
  const ctx = await WorkspaceContext.open({ root, cacheDir, sources: { feed } })
  t.after(() => ctx.close())
  writeFileSync(join(cacheDir, legacy), JSON.stringify({ leftover: true }))
  const hit = (await ctx.search({ query: "refundFee", sources: ["feed"] })).hits[0]
  allowed = false
  await assert.rejects(ctx.read(hit), { code: "ACCESS_DENIED" })
  assert.equal(readdirSync(cacheDir).includes(legacy), false)
  assert.deepEqual(readdirSync(cacheDir), [])
})

test("sibling cleanup keeps in-flight snapshot temp files", async (t) => {
  const { root } = fixture(t)
  const cacheDir = mkdtempSync(join(tmpdir(), "memora inflight "))
  t.after(() => rmSync(cacheDir, { recursive: true, force: true }))
  const first = await WorkspaceContext.open({
    root, cacheDir, sources: { feed: cachedFeed() },
  })
  await first.close()
  const [snapshot] = readdirSync(cacheDir)
  const inflight = snapshot + "." + randomUUID()
  writeFileSync(join(cacheDir, inflight), "partial")
  const second = await WorkspaceContext.open({
    root, cacheDir, sources: { feed: cachedFeed() },
  })
  t.after(() => second.close())
  const files = readdirSync(cacheDir)
  assert.equal(files.includes(snapshot), true)
  assert.equal(files.includes(inflight), true)
})

test("cache listing failures other than ENOENT are propagated", async (t) => {
  if (process.platform === "win32") return
  const { root } = fixture(t)
  const cacheDir = mkdtempSync(join(tmpdir(), "memora listing "))
  t.after(() => {
    chmodSync(cacheDir, 0o700)
    rmSync(cacheDir, { recursive: true, force: true })
  })
  let allowed = true
  const feed = cachedFeed({ authorize: async () => allowed })
  const ctx = await WorkspaceContext.open({ root, cacheDir, sources: { feed } })
  t.after(() => ctx.close())
  const hit = (await ctx.search({ query: "refundFee", sources: ["feed"] })).hits[0]
  assert.equal(readdirSync(cacheDir).length, 1)
  chmodSync(cacheDir, 0o300)
  allowed = false
  await assert.rejects(ctx.read(hit), { code: "EACCES" })
})


test("preview shares assembly but never grants read handles", async (t) => {
  const { root } = fixture(t)
  const ctx = await WorkspaceContext.open({ root, sources })
  t.after(() => ctx.close())
  const input = { query, sources: ["pr"], budgetBytes: 3500 }
  const preview = await ctx.preview(input)
  assert.ok(preview.evidence.length > 0)
  await assert.rejects(ctx.read({ handle: preview.evidence[0].handle }), { code: "HANDLE_EXPIRED" })
  const delivered = await ctx.assemble(input)
  assert.deepEqual(preview.evidence.map(e => e.ref), delivered.evidence.map(e => e.ref))
  assert.equal(preview.budget.usedBytes, Buffer.byteLength(JSON.stringify(preview)))
  const local = { query, sources: ["local"], budgetBytes: 3500 }
  const previous = (await ctx.assemble(local)).evidence[0].handle
  const before = await ctx.read({ handle: previous })
  await ctx.preview(local)
  assert.deepEqual(await ctx.read({ handle: previous }), before)
})
