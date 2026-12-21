#!/usr/bin/env node
// Compare search providers on a fixed set of queries.
// The harness starts RustXNG with a supplied profile unless --url is used.

import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdir, readFile, writeFile } from 'node:fs/promises'
import { createServer } from 'node:net'
import { dirname, join, resolve } from 'node:path'
import { performance } from 'node:perf_hooks'
import { fileURLToPath } from 'node:url'

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '..')
const KEY_REFS = [
  'EXA_API_KEY',
  'TAVILY_API_KEY',
  'PARALLEL_API_KEY',
  'FIRECRAWL_API_KEY',
  'ANYSEARCH_API_KEY',
  'YDC_API_KEY',
]
const DEFAULTS = {
  profile: 'standard',
  queries: join(repoRoot, 'bench', 'provider-comparison', 'queries.jsonl'),
  output: join(repoRoot, 'bench', 'provider-comparison', 'results'),
  providers: 'default',
  limit: 0,
  delayMs: 1000,
  language: 'en',
  maxResults: 5,
  requestTimeoutMs: 30000,
  startupTimeoutMs: 60000,
}

function sleep(ms) {
  return new Promise(resolve => setTimeout(resolve, ms))
}

function parseArgs(argv) {
  const options = { ...DEFAULTS }
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index]
    const next = () => {
      const value = argv[index + 1]
      if (value === undefined) throw new Error(`missing value for ${arg}`)
      index += 1
      return value
    }
    switch (arg) {
      case '--binary': options.binary = next(); break
      case '--config': options.config = next(); break
      case '--profile': options.profile = next(); break
      case '--url': options.url = next(); break
      case '--queries': options.queries = next(); break
      case '--output': options.output = next(); break
      case '--providers': options.providers = next(); break
      case '--limit': options.limit = Number(next()); break
      case '--delay-ms': options.delayMs = Number(next()); break
      case '--language': options.language = next(); break
      case '--max-results': options.maxResults = Number(next()); break
      case '--request-timeout-ms': options.requestTimeoutMs = Number(next()); break
      case '--startup-timeout-ms': options.startupTimeoutMs = Number(next()); break
      case '--keyless': options.keyless = true; break
      case '--help': options.help = true; break
      default: throw new Error(`unknown option: ${arg}`)
    }
  }
  if (!Number.isInteger(options.limit) || options.limit < 0) throw new Error('--limit must be a non-negative integer')
  if (!Number.isFinite(options.delayMs) || options.delayMs < 0) throw new Error('--delay-ms must be a non-negative number')
  if (!Number.isInteger(options.maxResults) || options.maxResults < 1) throw new Error('--max-results must be a positive integer')
  if (options.help !== true && options.url === undefined && options.binary === undefined) {
    throw new Error('provide --url for an existing server or --binary to start one')
  }
  return options
}

function printHelp() {
  console.log(`Usage: node tools/bench_providers.mjs --binary <rustxng> --config <overlay.toml> [options]

Options:
  --url <url>                 Use an already-running RustXNG server
  --binary <path>             RustXNG executable to start
  --config <path>             Overlay TOML passed with --config
  --profile <name>            Built-in profile (default: standard)
  --providers <list>          Comma-separated engine names, or "default" (default: default)
  --queries <path>            JSONL query set (default: bench/provider-comparison/queries.jsonl)
  --output <dir>              Result directory (default: bench/provider-comparison/results)
  --limit <n>                 Run only the first n queries (0 = all)
  --delay-ms <n>              Pause between requests (default: 1000)
  --language <code>           Request language (default: en)
  --max-results <n>           Results per request (default: 5)
  --request-timeout-ms <n>    Per-request timeout (default: 30000)
  --startup-timeout-ms <n>    Wait for /healthz (default: 60000)
  --keyless                   Remove provider API-key variables from the child environment
`)
}

function findFreePort() {
  return new Promise((resolvePort, reject) => {
    const server = createServer()
    server.once('error', reject)
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address()
      server.close(error => (error ? reject(error) : resolvePort(port)))
    })
  })
}

async function readQueries(path, limit) {
  const text = await readFile(path, 'utf8')
  const queries = text
    .split(/\r?\n/)
    .map(line => line.trim())
    .filter(line => line.length > 0 && !line.startsWith('#'))
    .map((line, index) => {
      const value = JSON.parse(line)
      if (typeof value.query !== 'string' || value.query.trim().length === 0) {
        throw new Error(`query ${index + 1} has no query text`)
      }
      return value
    })
  return limit > 0 ? queries.slice(0, limit) : queries
}

function stopChild(child) {
  if (child === undefined || child.exitCode !== null) return Promise.resolve()
  const exited = once(child, 'exit')
  child.kill('SIGTERM')
  return Promise.race([exited, sleep(5000)]).then(() => {
    if (child.exitCode === null) child.kill('SIGKILL')
    return Promise.race([once(child, 'exit'), sleep(2000)])
  })
}

async function waitForHealth(url, child, timeoutMs, serverLog) {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (child?.exitCode !== null && child?.exitCode !== undefined) {
      throw new Error(`RustXNG exited with code ${child.exitCode}: ${serverLog.text.slice(-2000)}`)
    }
    try {
      const response = await fetch(`${url}/healthz`, { signal: AbortSignal.timeout(2000) })
      if (response.ok) return
    } catch {
      // Startup is still in progress.
    }
    await sleep(250)
  }
  throw new Error(`RustXNG did not become ready at ${url}`)
}

async function search(baseUrl, query, provider, options) {
  const url = new URL('/search', baseUrl)
  url.searchParams.set('q', query.query)
  url.searchParams.set('format', 'json')
  url.searchParams.set('language', query.language ?? options.language)
  url.searchParams.set('max_results', String(options.maxResults))
  if (provider !== 'default') {
    url.searchParams.set('engines', provider)
    url.searchParams.set('strict_engines', '1')
  }

  const controller = new AbortController()
  const timer = setTimeout(() => controller.abort(), options.requestTimeoutMs)
  const started = performance.now()
  try {
    const response = await fetch(url, {
      headers: { accept: 'application/json', 'user-agent': 'rustxng-provider-benchmark' },
      signal: controller.signal,
    })
    if (!response.ok) throw new Error(`HTTP ${response.status}`)
    const body = await response.json()
    return {
      elapsedMs: performance.now() - started,
      results: Array.isArray(body.results) ? body.results : [],
      upstreamErrors: Array.isArray(body.unresponsive_engines) ? body.unresponsive_engines : [],
      error: null,
    }
  } catch (error) {
    return {
      elapsedMs: performance.now() - started,
      results: [],
      upstreamErrors: [],
      error: error instanceof Error && error.name === 'AbortError' ? 'timeout' : String(error),
    }
  } finally {
    clearTimeout(timer)
  }
}

function measuredRank(results, query) {
  const expected = Array.isArray(query.expected) ? query.expected : []
  for (let index = 0; index < results.length; index += 1) {
    const url = String(results[index]?.url ?? '').toLowerCase()
    if (expected.some(fragment => url.includes(String(fragment).toLowerCase()))) return index + 1
  }
  return null
}

function percentile(values, fraction) {
  if (values.length === 0) return null
  const sorted = [...values].sort((left, right) => left - right)
  const index = Math.min(sorted.length - 1, Math.floor(sorted.length * fraction))
  return sorted[index]
}

function summarize(records, providers) {
  const metrics = {}
  for (const provider of providers) {
    const rows = records.filter(record => record.provider === provider)
    const ranks = rows.map(record => record.rank).filter(rank => rank !== null)
    const latencies = rows.map(record => record.elapsedMs)
    const successCount = rows.filter(record => record.error === null).length
    metrics[provider] = {
      requests: rows.length,
      hit1: ranks.filter(rank => rank === 1).length,
      hit3: ranks.filter(rank => rank <= 3).length,
      hit5: ranks.filter(rank => rank <= 5).length,
      mrr: rows.length === 0 ? 0 : ranks.reduce((sum, rank) => sum + 1 / rank, 0) / rows.length,
      empty: rows.filter(record => record.error === null && record.resultCount === 0).length,
      errors: rows.filter(record => record.error !== null).length,
      p50Ms: percentile(latencies, 0.5),
      p95Ms: percentile(latencies, 0.95),
      avgResults: successCount === 0 ? 0 : rows.reduce((sum, record) => sum + record.resultCount, 0) / rows.length,
    }
  }
  return metrics
}

function markdown(metrics, options, queryCount) {
  const percent = value => `${(100 * value).toFixed(1)}%`
  const lines = [
    '# Provider comparison',
    '',
    `Queries: ${queryCount}; max results: ${options.maxResults}; language: ${options.language}; keyless: ${options.keyless === true}`,
    '',
    '| Provider | Requests | Hit@1 | Hit@3 | Hit@5 | MRR | Empty | Errors | p50 ms | p95 ms | Avg results |',
    '|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|',
  ]
  for (const [provider, metric] of Object.entries(metrics)) {
    const requests = metric.requests || 1
    lines.push(
      `| ${provider} | ${metric.requests} | ${percent(metric.hit1 / requests)} | ${percent(metric.hit3 / requests)} | ${percent(metric.hit5 / requests)} | ${metric.mrr.toFixed(3)} | ${metric.empty} | ${metric.errors} | ${metric.p50Ms === null ? '-' : Math.round(metric.p50Ms)} | ${metric.p95Ms === null ? '-' : Math.round(metric.p95Ms)} | ${metric.avgResults.toFixed(2)} |`,
    )
  }
  lines.push('', 'Hit@k counts queries where an expected URL appeared in the first k results. MRR uses the reciprocal rank of the first expected URL; missing results contribute zero.', '')
  return lines.join('\n')
}

async function startBenchmarkServer(options) {
  const port = await findFreePort()
  const baseUrl = `http://127.0.0.1:${port}`
  const env = { ...process.env }
  if (options.keyless === true) {
    for (const ref of KEY_REFS) delete env[ref]
  }
  const args = ['--bind', '127.0.0.1', '--port', String(port), '--profile', options.profile]
  if (options.config !== undefined) args.push('--config', resolve(options.config))
  const child = spawn(resolve(options.binary), args, {
    env,
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
  })
  const serverLog = { text: '' }
  child.stdout.on('data', chunk => {
    serverLog.text = `${serverLog.text}${chunk.toString()}`.slice(-8000)
  })
  child.stderr.on('data', chunk => {
    serverLog.text = `${serverLog.text}${chunk.toString()}`.slice(-8000)
  })
  try {
    await waitForHealth(baseUrl, child, options.startupTimeoutMs, serverLog)
    return { baseUrl, child }
  } catch (error) {
    await stopChild(child)
    throw error
  }
}

async function main() {
  const options = parseArgs(process.argv.slice(2))
  if (options.help === true) {
    printHelp()
    return
  }
  const queries = await readQueries(resolve(options.queries), options.limit)
  if (queries.length === 0) throw new Error('the query set is empty')
  const providers = options.providers
    .split(',')
    .map(value => value.trim())
    .filter(value => value.length > 0)
  if (providers.length === 0) throw new Error('at least one provider is required')

  const records = []
  const startedAt = new Date().toISOString()
  for (const provider of providers) {
    let child
    let baseUrl
    if (options.url === undefined) {
      const server = await startBenchmarkServer(options)
      child = server.child
      baseUrl = server.baseUrl
    } else {
      baseUrl = options.url.replace(/\/+$/, '')
    }
    try {
      for (const query of queries) {
        const searchResult = await search(baseUrl, query, provider, options)
        const rank = measuredRank(searchResult.results, query)
        records.push({
          provider,
          query: query.id ?? query.query,
          queryText: query.query,
          expected: query.expected ?? [],
          rank,
          resultCount: searchResult.results.length,
          elapsedMs: searchResult.elapsedMs,
          error: searchResult.error,
          upstreamErrors: searchResult.upstreamErrors,
          topResults: searchResult.results.slice(0, options.maxResults).map(result => ({
            url: result.url,
            title: result.title,
            engines: result.engines,
          })),
        })
        const outcome = searchResult.error === null ? `hit@${rank ?? '-'}` : `error=${searchResult.error}`
        console.log(`${provider} | ${query.id ?? query.query} | ${outcome} | ${Math.round(searchResult.elapsedMs)}ms`)
        if (options.delayMs > 0) await sleep(options.delayMs)
      }
    } finally {
      await stopChild(child)
    }
  }

  const metrics = summarize(records, providers)
  await mkdir(resolve(options.output), { recursive: true })
  await writeFile(join(resolve(options.output), 'requests.jsonl'), records.map(record => JSON.stringify(record)).join('\n') + '\n')
  await writeFile(join(resolve(options.output), 'summary.json'), JSON.stringify({ startedAt, options, queries: queries.length, metrics }, null, 2) + '\n')
  await writeFile(join(resolve(options.output), 'summary.md'), markdown(metrics, options, queries.length))
  console.log('')
  console.log(markdown(metrics, options, queries.length))
}

main().catch(error => {
  console.error(error instanceof Error ? error.message : error)
  process.exitCode = 1
})
