/**
 * Zero-dependency TypeScript client for the RustXNG HTTP API.
 *
 * Uses the native `fetch` of Node >= 20 with `AbortSignal` cancellation and
 * consumes the SSE research stream across chunk boundaries. Redirects are
 * refused by default; when `followRedirects` is enabled, credentials are
 * never forwarded on cross-origin hops. Optional parameters of the upcoming
 * v0.50/v0.60/v0.70 revisions (`explain`, `mode`, `tokenizer`, `max_tokens`,
 * `include_evidence`, `POST /research`) are forwarded only when set, so the
 * client works against current and future servers alike.
 */

import type {
  ClientOptions,
  CrawlOptions,
  CrawlReport,
  ExtractOptions,
  ExtractReport,
  MapOptions,
  MapReport,
  Readiness,
  RequestOptions,
  ResearchEvent,
  ResearchOptions,
  ResearchReport,
  ScrapeBatchOptions,
  ScrapeBatchReport,
  ScrapeOptions,
  ScrapeResult,
  SearchOptions,
  SearchResponse,
} from "./types.js";

export const DEFAULT_BASE_URL = "http://127.0.0.1:29483";
export const DEFAULT_TIMEOUT_MS = 30_000;

// Bounds that keep a hostile or broken SSE stream from growing client memory
// without limit: one line and one pending frame event.
export const MAX_SSE_LINE_CHARS = 1_000_000;
export const MAX_SSE_EVENT_CHARS = 4_000_000;
const MAX_REDIRECTS = 10;

// Header names containing any of these markers are credentials; they must
// never leave the origin the caller pointed the client at.
const SENSITIVE_HEADER_MARKERS = [
  "authorization",
  "auth",
  "token",
  "api-key",
  "cookie",
  "secret",
  "session",
] as const;

function isSensitiveHeader(name: string): boolean {
  const lowered = name.toLowerCase();
  return SENSITIVE_HEADER_MARKERS.some((marker) => lowered.includes(marker));
}

function sameOrigin(first: string, second: string): boolean {
  return new URL(first).origin === new URL(second).origin;
}

function isRedirectStatus(status: number): boolean {
  return status === 301 || status === 302 || status === 303 || status === 307 || status === 308;
}

export class RustXNGError extends Error {
  constructor(message: string, options?: ErrorOptions) {
    super(message, options);
    this.name = "RustXNGError";
  }
}

export class RustXNGHttpError extends RustXNGError {
  /** Raw HTTP status code. */
  readonly status: number;
  /** Human-readable reason: the JSON `error` field when the body is JSON. */
  readonly reason: string;
  /** Raw response body, kept for `error_kind` inspection. */
  readonly body: string;
  /** `Retry-After` header of 429/503 responses, when the server sent one. */
  readonly retryAfter: string | null;

  constructor(status: number, reason: string, body: string, retryAfter: string | null = null) {
    super(`HTTP ${status}: ${reason}`);
    this.name = "RustXNGHttpError";
    this.status = status;
    this.reason = reason;
    this.body = body;
    this.retryAfter = retryAfter;
  }
}

export class RustXNGTimeoutError extends RustXNGError {
  readonly timeoutMs: number;

  constructor(timeoutMs: number) {
    super(`request timed out after ${timeoutMs}ms`);
    this.name = "RustXNGTimeoutError";
    this.timeoutMs = timeoutMs;
  }
}

function joinList(value: string | string[] | undefined): string | undefined {
  return Array.isArray(value) ? value.join(",") : value;
}

/** Fields that exist only on `POST /research` (v0.50+). */
const RESEARCH_POST_KEYS = ["depth", "timeout_secs", "max_requests", "queries"] as const;

interface ResearchPayload {
  max_queries?: number;
  max_sources?: number;
  depth?: number;
  timeout_secs?: number;
  max_requests?: number;
  max_tokens?: number;
  tokenizer?: string;
  queries?: string[];
  include_evidence?: boolean;
}

function researchPayload(options: ResearchOptions): ResearchPayload {
  const payload: ResearchPayload = {};
  if (options.max_queries !== undefined) payload.max_queries = options.max_queries;
  if (options.max_sources !== undefined) payload.max_sources = options.max_sources;
  if (options.depth !== undefined) payload.depth = options.depth;
  if (options.timeout_secs !== undefined) payload.timeout_secs = options.timeout_secs;
  if (options.max_requests !== undefined) payload.max_requests = options.max_requests;
  if (options.max_tokens !== undefined) payload.max_tokens = options.max_tokens;
  if (options.tokenizer !== undefined) payload.tokenizer = options.tokenizer;
  if (options.queries !== undefined) payload.queries = options.queries;
  if (options.includeEvidence !== undefined) payload.include_evidence = options.includeEvidence;
  return payload;
}

function researchUsesPost(payload: ResearchPayload): boolean {
  return RESEARCH_POST_KEYS.some((key) => key in payload);
}

function researchParams(q: string, payload: ResearchPayload) {
  const { queries: _queries, include_evidence, ...options } = payload;
  return { ...options, q, include_evidence: queryFlag(include_evidence) };
}

function queryFlag(value: boolean | undefined): string | undefined {
  return value === undefined ? undefined : value ? "1" : "0";
}

function mediaType(response: Response): string {
  return (response.headers.get("content-type") ?? "").split(";", 1)[0].trim().toLowerCase();
}

function withTruncationAlias<T extends { truncated_by_budget?: boolean }>(report: T): T {
  if (report.truncated_by_budget !== undefined) {
    Object.assign(report, { truncatedByBudget: report.truncated_by_budget });
  }
  return report;
}

function withResearchAliases(report: ResearchReport): ResearchReport {
  if (report.stop_reason !== undefined) report.stopReason = report.stop_reason;
  if (report.budget_usage !== undefined) report.budgetUsage = report.budget_usage;
  return report;
}

function doneData(data: unknown): unknown {
  if (data === null || typeof data !== "object") return data;
  if ("type" in data && data.type === "done" && "report" in data) {
    data = data.report;
  }
  return data !== null && typeof data === "object"
    ? withResearchAliases(data as ResearchReport)
    : data;
}

const RESEARCH_EVENTS = new Set(["stage", "query", "source", "evidence", "warning", "done"]);

/**
 * Parse an SSE body into `ResearchEvent` frames.
 *
 * Lines may end with any of the SSE terminators (`\r\n`, `\n`, `\r`);
 * frames are delimited by blank lines, so payloads split across network
 * chunks or across multiple `data:` lines are reassembled before parsing.
 * `event:`/`data:` state resets on every blank line, but a frame is only
 * dispatched when it collected at least one `data:` line (a lone `event:`
 * line carries no payload). Line and frame sizes are
 * bounded so a broken stream cannot grow client memory without limit.
 */
async function* parseSse(
  body: ReadableStream<Uint8Array>,
): AsyncGenerator<ResearchEvent, void, unknown> {
  const reader = body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  let eventName: string | undefined;
  const dataLines: string[] = [];
  let eventChars = 0;

  const dispatch = (): ResearchEvent | undefined => {
    if (dataLines.length === 0) {
      // A blank line with no data: resets the pending event name.
      eventName = undefined;
      return undefined;
    }
    const payload = dataLines.join("\n");
    dataLines.length = 0;
    eventChars = 0;
    const name = eventName ?? "message";
    eventName = undefined;
    let data: unknown = payload;
    try {
      data = JSON.parse(payload);
    } catch (cause) {
      if (RESEARCH_EVENTS.has(name)) {
        throw new RustXNGError(`invalid JSON in research ${name} event`, { cause });
      }
    }
    return { event: name, data: name === "done" ? doneData(data) : data };
  };

  const processLine = (line: string): ResearchEvent | undefined => {
    if (line === "") return dispatch();
    if (line.startsWith(":")) return undefined; // comment / keepalive
    if (line.startsWith("event:")) {
      eventName = line.slice("event:".length).trim();
      return undefined;
    }
    if (line.startsWith("data:")) {
      let payload = line.slice("data:".length);
      // The spec strips exactly one leading space after the colon.
      if (payload.startsWith(" ")) payload = payload.slice(1);
      eventChars += payload.length + 1;
      if (eventChars > MAX_SSE_EVENT_CHARS) {
        throw new RustXNGError(`SSE event exceeds ${MAX_SSE_EVENT_CHARS} characters`);
      }
      dataLines.push(payload);
    }
    // `id:` and `retry:` carry nothing useful for a research stream.
    return undefined;
  };

  /** The next complete line, or null when none arrived yet. A trailing `\r`
   * is held back so `\r\n` is never read as two line breaks. */
  const takeLine = (): string | null => {
    const cr = buffer.indexOf("\r");
    const lf = buffer.indexOf("\n");
    if (cr === -1 && lf === -1) {
      if (buffer.length > MAX_SSE_LINE_CHARS) {
        throw new RustXNGError(`SSE line exceeds ${MAX_SSE_LINE_CHARS} characters`);
      }
      return null;
    }
    if (cr === -1 || (lf !== -1 && lf < cr)) {
      const line = buffer.slice(0, lf);
      buffer = buffer.slice(lf + 1);
      return line;
    }
    if (cr === buffer.length - 1) return null; // may join a `\n` in the next chunk
    const line = buffer.slice(0, cr);
    buffer = buffer.slice(buffer.charCodeAt(cr + 1) === 10 ? cr + 2 : cr + 1);
    return line;
  };

  let reachedEof = false;
  try {
    let chunk = await reader.read();
    while (!chunk.done) {
      buffer += decoder.decode(chunk.value, { stream: true });
      for (let line = takeLine(); line !== null; line = takeLine()) {
        if (line.length > MAX_SSE_LINE_CHARS) {
          throw new RustXNGError(`SSE line exceeds ${MAX_SSE_LINE_CHARS} characters`);
        }
        const frame = processLine(line);
        if (frame !== undefined) yield frame;
      }
      chunk = await reader.read();
    }
    reachedEof = true;
    buffer += decoder.decode();
    if (buffer.length > 0) {
      // The stream may end mid-line: a trailing `\r` still terminates it.
      const frame = processLine(buffer.replace(/\r$/, ""));
      if (frame !== undefined) yield frame;
    }
    const final = dispatch();
    if (final !== undefined) yield final;
  } finally {
    if (!reachedEof) await reader.cancel().catch(() => undefined);
    reader.releaseLock();
  }
}

interface RequestInitOptions extends RequestOptions {
  method?: string;
  params?: Record<string, string | number | undefined>;
  jsonBody?: unknown;
  headers?: Record<string, string>;
}

export class RustXNGClient {
  readonly baseUrl: string;
  readonly timeoutMs: number;
  private readonly defaultHeaders: Record<string, string>;
  private readonly followRedirects: boolean;

  constructor(options: ClientOptions = {}) {
    const baseUrl = options.baseUrl ?? DEFAULT_BASE_URL;
    if (baseUrl.includes("?") || baseUrl.includes("#")) {
      // A stray query or fragment would be silently appended to every
      // endpoint path, corrupting every request.
      throw new RustXNGError("baseUrl must not contain a query string or fragment");
    }
    this.baseUrl = baseUrl.replace(/\/+$/, "");
    this.timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
    this.defaultHeaders = { ...(options.headers ?? {}) };
    // Redirects are refused by default: an automatic hop could hand the
    // caller's credentials to whatever the server points at.
    this.followRedirects = options.followRedirects ?? false;
  }

  // -- HTTP plumbing ------------------------------------------------------

  private buildUrl(path: string, params?: Record<string, string | number | undefined>): string {
    const url = new URL(`${this.baseUrl}${path}`);
    if (params !== undefined) {
      for (const [key, value] of Object.entries(params)) {
        if (value !== undefined) url.searchParams.set(key, String(value));
      }
    }
    return url.toString();
  }

  /**
   * Perform one request and consume its response. The caller `signal` stays
   * attached until `consume` settles, so an abort also interrupts the body.
   */
  private async request<T>(
    path: string,
    init: RequestInitOptions,
    consume: (response: Response) => Promise<T>,
  ): Promise<T> {
    const { response, release } = await this.openResponse(path, init);
    try {
      const value = await consume(response);
      // A fully buffered body can still be read after the abort.
      init.signal?.throwIfAborted();
      return value;
    } finally {
      release();
    }
  }

  /**
   * Resolve on response headers; `release` detaches the caller `signal`.
   * `timeoutMs` bounds the wait for headers only, so a body may outlive it.
   * A caller abort propagates unchanged; an internal timeout becomes
   * `RustXNGTimeoutError`.
   *
   * Redirects are handled manually: by default a 3xx answer is surfaced as
   * `RustXNGHttpError`. With `followRedirects` enabled, hops are followed up
   * to a bound, and credential-bearing headers are dropped on cross-origin
   * hops so they never leave the configured origin.
   */
  private async openResponse(
    path: string,
    init: RequestInitOptions,
  ): Promise<{ response: Response; release: () => void }> {
    const method = init.method ?? "GET";
    const timeoutMs = init.timeoutMs ?? this.timeoutMs;
    const headers = new Headers({ accept: "application/json" });
    for (const [name, value] of Object.entries(this.defaultHeaders)) headers.set(name, value);
    let body: string | undefined;
    if (init.jsonBody !== undefined) {
      body = JSON.stringify(init.jsonBody);
      headers.set("content-type", "application/json");
    }
    for (const [name, value] of Object.entries(init.headers ?? {})) headers.set(name, value);

    const controller = new AbortController();
    const timer = setTimeout(() => {
      controller.abort(new DOMException("request timed out", "TimeoutError"));
    }, timeoutMs);
    const callerSignal = init.signal;
    const forwardAbort = () => controller.abort(callerSignal?.reason);
    if (callerSignal !== undefined) {
      if (callerSignal.aborted) controller.abort(callerSignal.reason);
      else callerSignal.addEventListener("abort", forwardAbort, { once: true });
    }

    const release = () => callerSignal?.removeEventListener("abort", forwardAbort);

    try {
      let url = this.buildUrl(path, init.params);
      let requestMethod = method;
      let requestBody = body;
      let response = await fetch(url, {
        method: requestMethod,
        headers,
        body: requestBody,
        redirect: "manual",
        signal: controller.signal,
      });
      for (let hops = 0; this.followRedirects && isRedirectStatus(response.status); hops++) {
        const location = response.headers.get("location");
        if (location === null || hops >= MAX_REDIRECTS) {
          await response.body?.cancel();
          throw new RustXNGError(`too many redirects (max ${MAX_REDIRECTS})`);
        }
        const target = new URL(location, url).toString();
        if (!sameOrigin(url, target)) {
          for (const name of [...headers.keys()]) {
            if (isSensitiveHeader(name)) headers.delete(name);
          }
        }
        // 307/308 preserve the method and body; the others become GET.
        if (response.status !== 307 && response.status !== 308) {
          requestMethod = "GET";
          requestBody = undefined;
        }
        url = target;
        response = await fetch(url, {
          method: requestMethod,
          headers,
          body: requestBody,
          redirect: "manual",
          signal: controller.signal,
        });
      }
      return { response, release };
    } catch (error) {
      release();
      if (callerSignal?.aborted) throw error;
      if (error instanceof RustXNGError) throw error;
      const reason = controller.signal.reason;
      const timedOut =
        (error instanceof DOMException && error.name === "TimeoutError") ||
        (reason instanceof DOMException && reason.name === "TimeoutError");
      if (timedOut) throw new RustXNGTimeoutError(timeoutMs);
      const detail = error instanceof Error ? error.message : String(error);
      throw new RustXNGError(`request failed: ${detail}`, { cause: error });
    } finally {
      clearTimeout(timer);
    }
  }

  /** Read the body and raise a typed error for a non-2xx response. */
  private async httpError(response: Response): Promise<never> {
    const body = await response.text();
    let reason = body;
    try {
      const parsed: unknown = JSON.parse(body);
      if (
        parsed !== null &&
        typeof parsed === "object" &&
        "error" in parsed &&
        typeof (parsed as { error: unknown }).error === "string"
      ) {
        reason = (parsed as { error: string }).error;
      }
    } catch {
      // Non-JSON body: keep the raw text as the reason.
    }
    throw new RustXNGHttpError(
      response.status,
      reason,
      body,
      response.headers.get("retry-after"),
    );
  }

  private async parseJson<T>(response: Response, signal?: AbortSignal): Promise<T> {
    if (!response.ok) await this.httpError(response);
    return this.decodeJson<T>(response, signal);
  }

  private requestJson<T>(path: string, init: RequestInitOptions): Promise<T> {
    return this.request(path, init, (response) => this.parseJson<T>(response, init.signal));
  }

  private async decodeJson<T>(response: Response, signal?: AbortSignal): Promise<T> {
    const type = mediaType(response);
    if (type !== "application/json") {
      await response.body?.cancel().catch(() => undefined);
      throw new RustXNGError(`unexpected response media type: ${type || "(missing)"}`);
    }
    try {
      return (await response.json()) as T;
    } catch (cause) {
      if (signal?.aborted) throw cause;
      throw new RustXNGError("failed to decode JSON response", { cause });
    }
  }

  // -- Endpoints ----------------------------------------------------------

  /** Liveness probe; the body is always the plain text "OK". */
  async healthz(options: RequestOptions = {}): Promise<string> {
    return this.request("/healthz", options, async (response) => {
      if (!response.ok) await this.httpError(response);
      return (await response.text()).trim();
    });
  }

  /**
   * Searchability check. A 503 is a valid answer (`ready: false` with
   * reasons), not an error: only unexpected statuses and transport problems
   * raise.
   */
  async readyz(options: RequestOptions = {}): Promise<Readiness> {
    return this.request("/readyz", options, async (response) => {
      if (response.status !== 200 && response.status !== 503) {
        // httpError always throws; the parse below only runs for valid answers.
        await this.httpError(response);
      }
      return this.decodeJson<Readiness>(response, options.signal);
    });
  }

  /** Search the web (SearXNG-compatible JSON). Lists are joined with commas. */
  async search(
    q: string,
    options: SearchOptions = {},
    request: RequestOptions = {},
  ): Promise<SearchResponse> {
    const params: Record<string, string | number | undefined> = {
      q,
      format: "json",
      pageno: options.pageno,
      categories: joinList(options.categories),
      engines: joinList(options.engines),
      enabled_engines: joinList(options.enabled_engines ?? options.enabledEngines),
      disabled_engines: joinList(options.disabled_engines ?? options.disabledEngines),
      enabled_plugins: joinList(options.enabled_plugins ?? options.enabledPlugins),
      disabled_plugins: joinList(options.disabled_plugins ?? options.disabledPlugins),
      language: options.language,
      time_range: options.time_range,
      safesearch: options.safesearch,
      include_raw_content: options.include_raw_content ? "1" : undefined,
      explain: options.explain ? "1" : undefined,
      mode: options.mode,
      include_evidence: options.include_evidence ? "1" : undefined,
      tokenizer: options.tokenizer,
      max_tokens: options.max_tokens,
      max_results: options.maxResults,
      include_domains: joinList(options.includeDomains),
      exclude_domains: joinList(options.excludeDomains),
      strict_engines: queryFlag(options.strictEngines),
      full: queryFlag(options.full),
      strategy: options.strategy,
      timeout_limit: options.timeoutLimit,
      locale: options.locale,
      accept_language: options.acceptLanguage,
    };
    return withTruncationAlias(
      await this.requestJson<SearchResponse>("/search", { ...request, params }),
    );
  }

  /** Fetch one page and return it in the requested formats. */
  async scrape(
    url: string,
    options: ScrapeOptions = {},
    request: RequestOptions = {},
  ): Promise<ScrapeResult> {
    const params: Record<string, string | number | undefined> = {
      url,
      formats: joinList(options.formats),
      max_chars: options.max_chars,
      accept_language: options.accept_language,
      include_fingerprint: options.include_fingerprint ? "1" : undefined,
      if_modified_since: options.if_modified_since,
      if_none_match: options.if_none_match,
      tokenizer: options.tokenizer,
      max_tokens: options.max_tokens,
      chunk_tokens: options.chunkTokens,
      chunk_overlap: options.chunkOverlap,
    };
    return withTruncationAlias(
      await this.requestJson<ScrapeResult>("/scrape", { ...request, params }),
    );
  }

  /**
   * Fetch up to 16 pages in one batch; results come back in request order
   * and one failing URL never fails the batch.
   */
  async scrapeBatch(
    urls: string[],
    options: ScrapeBatchOptions = {},
    request: RequestOptions = {},
  ): Promise<ScrapeBatchReport> {
    const body: Record<string, unknown> = { urls };
    if (options.formats !== undefined) {
      body.formats = Array.isArray(options.formats) ? options.formats : [options.formats];
    }
    if (options.max_chars !== undefined) body.max_chars = options.max_chars;
    if (options.accept_language !== undefined) body.accept_language = options.accept_language;
    if (options.include_fingerprint) body.include_fingerprint = true;
    if (options.if_modified_since !== undefined) body.if_modified_since = options.if_modified_since;
    if (options.if_none_match !== undefined) body.if_none_match = options.if_none_match;
    if (options.tokenizer !== undefined) body.tokenizer = options.tokenizer;
    if (options.max_tokens !== undefined) body.max_tokens = options.max_tokens;
    if (options.chunkTokens !== undefined) body.chunk_tokens = options.chunkTokens;
    if (options.chunkOverlap !== undefined) body.chunk_overlap = options.chunkOverlap;
    const report = await this.requestJson<ScrapeBatchReport>("/scrape", {
      ...request,
      method: "POST",
      jsonBody: body,
    });
    report.results.forEach(withTruncationAlias);
    return withTruncationAlias(report);
  }

  /** Crawl one site breadth-first within the same origin. */
  async crawl(
    url: string,
    options: CrawlOptions = {},
    request: RequestOptions = {},
  ): Promise<CrawlReport> {
    const params: Record<string, string | number | undefined> = {
      url,
      limit: options.limit,
      depth: options.depth,
      max_chars: options.max_chars,
      include_links: options.include_links ? "1" : undefined,
      include_records: options.include_records ? "1" : undefined,
      include_sitemap: options.include_sitemap ? "1" : undefined,
      include_paths: joinList(options.include_paths),
      exclude_paths: joinList(options.exclude_paths),
      accept_language: options.accept_language,
      include_chunks: queryFlag(options.includeChunks),
      tokenizer: options.tokenizer,
      max_tokens: options.maxTokens,
    };
    return withTruncationAlias(
      await this.requestJson<CrawlReport>("/crawl", { ...request, params }),
    );
  }

  /**
   * List the URLs of a site via robots sitemaps and seed links.
   * `include_seed_links: false` (v0.50+) disables the seed-page link
   * fallback; by default the flag is left to the server.
   */
  async map(
    url: string,
    options: MapOptions = {},
    request: RequestOptions = {},
  ): Promise<MapReport> {
    const params: Record<string, string | number | undefined> = {
      url,
      limit: options.limit,
      include_seed_links: options.include_seed_links === false ? "0" : undefined,
    };
    return this.requestJson<MapReport>("/map", { ...request, params });
  }

  /** Extract structured records (JSON-LD, tables, definition lists). */
  async extract(
    url: string,
    options: ExtractOptions = {},
    request: RequestOptions = {},
  ): Promise<ExtractReport> {
    const params: Record<string, string | number | undefined> = {
      url,
      limit: options.limit,
      accept_language: options.accept_language,
    };
    return this.requestJson<ExtractReport>("/extract", { ...request, params });
  }

  /**
   * Deep research: plan sub-queries, search, fetch, synthesise.
   * The v0.50+ options (`depth`, `timeout_secs`, `max_requests`, `queries`)
   * switch the request to `POST /research`.
   */
  async research(
    q: string,
    options: ResearchOptions = {},
    request: RequestOptions = {},
  ): Promise<ResearchReport> {
    const payload = researchPayload(options);
    // `queries` implies POST, so the GET query string is safe otherwise.
    const init: RequestInitOptions = researchUsesPost(payload)
      ? { ...request, method: "POST", jsonBody: { question: q, ...payload } }
      : { ...request, params: researchParams(q, payload) };
    return withResearchAliases(await this.requestJson<ResearchReport>("/research", init));
  }

  /**
   * Like `research` but consumes the run as an SSE stream, yielding one
   * `ResearchEvent` per frame. The `done` event carries the report for both
   * SSE and plain JSON responses.
   */
  async *researchStream(
    q: string,
    options: ResearchOptions = {},
    request: RequestOptions = {},
  ): AsyncGenerator<ResearchEvent, void, unknown> {
    const payload = researchPayload(options);
    const init = { ...request, headers: { accept: "text/event-stream" } };
    const { response, release } = await this.openResponse("/research", researchUsesPost(payload)
      ? { ...init, method: "POST", jsonBody: { question: q, ...payload } }
      : { ...init, params: researchParams(q, payload) });
    try {
      if (!response.ok) await this.httpError(response);
      const type = mediaType(response);
      if (type === "application/json") {
        yield { event: "done", data: doneData(await this.decodeJson(response, request.signal)) };
        return;
      }
      if (type !== "text/event-stream") {
        await response.body?.cancel().catch(() => undefined);
        throw new RustXNGError(`unexpected response media type: ${type || "(missing)"}`);
      }
      if (response.body === null) throw new RustXNGError("research stream has no body");
      yield* parseSse(response.body);
    } catch (cause) {
      if (request.signal?.aborted || cause instanceof RustXNGError) throw cause;
      throw new RustXNGError("research stream read failed", { cause });
    } finally {
      release();
    }
  }
}
