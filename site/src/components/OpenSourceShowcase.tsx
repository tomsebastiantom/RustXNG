import { type KeyboardEvent, useState } from 'react';
import { Check, Copy } from 'lucide-react';

export type SiteLang = 'ja' | 'en';

interface OpenSourceShowcaseProps {
  lang: SiteLang;
}

type StageId = 'search' | 'scrape' | 'research' | 'mcp';
type InstallId = 'cargo' | 'docker' | 'mcp';

const TERMINAL_DEMOS: {
  id: StageId;
  tab: string;
  captionJa: string;
  captionEn: string;
  command: string;
  output: string;
}[] = [
  {
    id: 'search',
    tab: 'GET /search',
    captionJa:
      '公開 API・RSS・ローカル Tantivy 索引を並列に引き、URL 正規化と重複排除を行った JSON を返します。',
    captionEn:
      'Queries documented APIs, RSS feeds, and local Tantivy indexes in parallel and returns deduplicated JSON.',
    command: `curl -sG http://127.0.0.1:29483/search --data-urlencode 'q=tokio runtime' -d format=json | jq '.results[:3]'`,
    output: `[
  {
    "title": "Tutorial | Tokio — An asynchronous Rust runtime",
    "url": "https://tokio.rs/tokio/tutorial",
    "engines": ["github", "crates.io", "wikipedia"],
    "score": 11.48
  },
  {
    "title": "tokio::task::spawn — API Documentation",
    "url": "https://docs.rs/tokio/latest/tokio/task/fn.spawn.html",
    "engines": ["crates.io", "github"],
    "score": 9.84
  },
  {
    "title": "Asynchronous Programming in Rust",
    "url": "https://rust-lang.github.io/async-book/",
    "engines": ["github", "local_tantivy"],
    "score": 8.41
  }
]`,
  },
  {
    id: 'scrape',
    tab: 'GET /scrape',
    captionJa:
      'robots.txt と全リダイレクト先の公開 IP を検証し、本文 Markdown・リンク・SHA-256 を抽出します。',
    captionEn:
      'Verifies robots.txt and public IPs across redirects, returning clean Markdown, links, and SHA-256.',
    command: `curl -sG http://127.0.0.1:29483/scrape \\
  --data-urlencode 'url=https://tokio.rs/tokio/tutorial' \\
  -d formats=markdown,links -d include_fingerprint=true`,
    output: `{
  "url": "https://tokio.rs/tokio/tutorial",
  "status": "ok",
  "elapsed_ms": 50,
  "truncated": false,
  "fetched_at": "2026-12-01T12:00:00Z",
  "title": "Tutorial | Tokio",
  "digest": "sha256:522671cf94be116857b19f7dd597ca143e14e14ad0b77f8c352480d636f1b60f",
  "markdown": "# Tokio tutorial\\n\\nTokio is an asynchronous runtime for Rust.",
  "links": ["https://tokio.rs/tokio/tutorial/spawning"],
  "fingerprint": "18e03168ad0a065b"
}`,
  },
  {
    id: 'research',
    tab: 'GET /research',
    captionJa:
      '検索とページ読解を段階的に実行し、引用と根拠を付けたレポートを SSE / NDJSON で逐次返します。',
    captionEn:
      'Runs staged searches and page reads, streaming an evidence-grounded report over SSE or NDJSON.',
    command: `curl -sN -G http://127.0.0.1:29483/research \\
  --data-urlencode 'q=tantivy bm25 scoring' -d depth=2 -d stream=true`,
    output: `event: stage
data: {"type":"stage","stage":1,"name":"plan","state":"completed"}

event: query
data: {"type":"query","stage":1,"query":"tantivy bm25 scoring"}

event: source
data: {"type":"source","stage":1,"url":"https://docs.rs/tantivy/latest/tantivy/","title":"tantivy — Rust","fetched":true}

event: evidence
data: {"type":"evidence","sources":8,"independent_sources":6,"quotes":12,"conflicts":0}

event: done
data: {"type":"done","report":{"sources":[...8],"elapsed_ms":8412}}`,
  },
  {
    id: 'mcp',
    tab: 'rustxng mcp',
    captionJa:
      '読み取り専用の search / read_page / scrape_page / research を stdio または HTTP（POST /mcp）で提供します。',
    captionEn:
      'Exposes read-only search, read_page, scrape_page, and research tools over stdio or Streamable HTTP (POST /mcp).',
    command: `rustxng mcp --profile standard`,
    output: `mcp server ready (stdio · profile=standard · read-only)
tools: search, read_page, scrape_page, research

-> call search { query: "tokio task spawn", limit: 5 }
<- 5 results (snippets <= 500 chars) · offset 0

-> call read_page { url: "https://tokio.rs/tokio/tutorial/spawning",
                    query: "tokio task spawn", max_chars: 4000,
                    tokenizer: "cl100k_base", max_payload_tokens: 4000 }
<- 3 passages · 1,180 tokens / 4,000 · next_offset: 4000

-> call research { query: "tokio task spawn cancellation safety", depth: 2, max_sources: 8 }
<- report · 8 sources · grounded quotes · stop_reason: null`,
  },
];

const INSTALL_TABS: { id: InstallId; label: string; cmd: string }[] = [
  {
    id: 'cargo',
    label: 'Cargo',
    cmd: `cargo install rustxng --locked
rustxng --bind 127.0.0.1 --port 29483`,
  },
  {
    id: 'docker',
    label: 'Docker',
    cmd: `docker run --rm -p 127.0.0.1:29483:29483 \\
  ghcr.io/rustxng/rustxng:latest --bind 0.0.0.0 --port 29483`,
  },
  {
    id: 'mcp',
    label: 'MCP',
    cmd: `rustxng mcp --profile standard`,
  },
];

// Roving-focus keys for a horizontal tablist with automatic activation.
function onTabKeyDown<T extends string>(
  event: KeyboardEvent<HTMLButtonElement>,
  ids: readonly T[],
  current: T,
  prefix: string,
  select: (id: T) => void,
) {
  const index = ids.indexOf(current);
  const target: Record<string, number> = {
    ArrowLeft: (index - 1 + ids.length) % ids.length,
    ArrowRight: (index + 1) % ids.length,
    Home: 0,
    End: ids.length - 1,
  };
  if (!(event.key in target)) return;
  event.preventDefault();
  const next = ids[target[event.key]];
  select(next);
  document.getElementById(`${prefix}-tab-${next}`)?.focus();
}

export function OpenSourceShowcase({ lang }: OpenSourceShowcaseProps) {
  const [stage, setStage] = useState<StageId>('search');
  const [installId, setInstallId] = useState<InstallId>('cargo');
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  const activeDemo =
    TERMINAL_DEMOS.find((t) => t.id === stage) ?? TERMINAL_DEMOS[0];
  const activeInstall =
    INSTALL_TABS.find((t) => t.id === installId) ?? INSTALL_TABS[0];

  const copyText = async (key: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      setTimeout(() => setCopiedKey(null), 1500);
    } catch {
      // Clipboard unavailable.
    }
  };

  return (
    <>
      {/* Band 2: Single authentic dark terminal window */}
      <section id="overview" className="border-t hairline py-24 sm:py-32">
        <div className="mx-auto max-w-[1040px] px-6 sm:px-8">
          <div className="flex flex-col justify-between gap-4 sm:flex-row sm:items-end">
            <div>
              <h2 className="text-[24px] font-bold tracking-[-0.025em] text-[var(--ink)] sm:text-[30px]">
                {lang === 'ja'
                  ? '検索・本文抽出・MCP の動作例'
                  : 'Search, extraction, and MCP'}
              </h2>
              <p className="mt-2.5 max-w-[58ch] text-[14px] leading-[1.8] text-[var(--ink-secondary)]">
                {lang === 'ja' ? activeDemo.captionJa : activeDemo.captionEn}
              </p>
            </div>
          </div>

          {/* Unified terminal frame (no nested SaaS cards) */}
          <div className="os-panel mt-8 overflow-hidden rounded-xl">
            <div className="flex flex-wrap items-center justify-between gap-3 border-b hairline bg-[var(--surface)] px-4 py-2.5">
              <div
                className="flex items-center gap-1"
                role="tablist"
                aria-label={lang === 'ja' ? '動作例' : 'Examples'}
              >
                {TERMINAL_DEMOS.map((item) => {
                  const selected = item.id === stage;
                  return (
                    <button
                      key={item.id}
                      type="button"
                      role="tab"
                      id={`demo-tab-${item.id}`}
                      aria-controls="demo-panel"
                      aria-selected={selected}
                      tabIndex={selected ? 0 : -1}
                      onClick={() => setStage(item.id)}
                      onKeyDown={(event) =>
                        onTabKeyDown(
                          event,
                          TERMINAL_DEMOS.map((t) => t.id),
                          item.id,
                          'demo',
                          setStage,
                        )
                      }
                      className="font-mono-tech cursor-pointer rounded-md px-3 py-1.5 text-[12px] transition-colors"
                      style={{
                        backgroundColor: selected
                          ? 'var(--bg)'
                          : 'transparent',
                        color: selected ? 'var(--ink)' : 'var(--ink-muted)',
                      }}
                    >
                      {item.tab}
                    </button>
                  );
                })}
              </div>

              <button
                type="button"
                onClick={() =>
                  copyText(`stage-${activeDemo.id}`, activeDemo.command)
                }
                className="inline-flex cursor-pointer items-center gap-1.5 rounded-md px-2.5 py-1 text-[12px] text-[var(--ink-muted)] transition-colors hover:text-[var(--ink)]"
              >
                {copiedKey === `stage-${activeDemo.id}` ? (
                  <Check
                    className="h-3.5 w-3.5"
                    style={{ color: 'var(--ok)' }}
                  />
                ) : (
                  <Copy className="h-3.5 w-3.5" />
                )}
                <span>
                  {copiedKey === `stage-${activeDemo.id}`
                    ? lang === 'ja'
                      ? 'コピー済'
                      : 'Copied'
                    : lang === 'ja'
                      ? 'コマンドをコピー'
                      : 'Copy command'}
                </span>
              </button>
            </div>

            <div
              id="demo-panel"
              role="tabpanel"
              aria-labelledby={`demo-tab-${stage}`}
              tabIndex={0}
              className="bg-[var(--bg)] p-5 sm:p-7"
            >
              <div className="font-mono-tech overflow-x-auto text-[12.5px] leading-[1.85]">
                <div className="text-[var(--ink)]">
                  <span className="mr-2.5 select-none text-[var(--accent-bright)]">
                    $
                  </span>
                  {activeDemo.command}
                </div>
                <pre className="m-0 mt-5 border-t hairline pt-5 text-[12px] leading-[1.85] text-[var(--ink-secondary)]">
                  {activeDemo.output}
                </pre>
              </div>
            </div>
          </div>
        </div>
      </section>

      {/* Specifications and API surface */}
      <section id="profiles" className="border-t hairline py-24 sm:py-32">
        <div className="mx-auto max-w-[1040px] px-6 sm:px-8">
          <div className="grid gap-10 border-b hairline pb-14 md:grid-cols-3 md:gap-8">
            <div>
              <h3 className="text-[15px] font-bold text-[var(--ink)]">
                {lang === 'ja' ? '単一バイナリ' : 'Single binary'}
              </h3>
              <p className="mt-2 mb-0 text-[13.5px] leading-[1.8] text-[var(--ink-secondary)]">
                {lang === 'ja'
                  ? '外部 DB 不要で起動。ローカル Tantivy 索引も利用できます。'
                  : 'Runs with no external DB. Optional local Tantivy indexing.'}
              </p>
            </div>
            <div>
              <h3 className="text-[15px] font-bold text-[var(--ink)]">
                {lang === 'ja' ? 'ループバック待受' : 'Loopback by default'}
              </h3>
              <p className="mt-2 mb-0 text-[13.5px] leading-[1.8] text-[var(--ink-secondary)]">
                {lang === 'ja'
                  ? '127.0.0.1 待受・テレメトリなし。公開 IP と robots.txt を検証。待受先の制限はオフライン検索ではありません。'
                  : 'Loopback bind, zero telemetry, public-IP and robots.txt checks. A loopback bind is not offline search.'}
              </p>
            </div>
            <div>
              <h3 className="text-[15px] font-bold text-[var(--ink)]">
                {lang === 'ja' ? 'UI・HTTP・MCP' : 'UI, HTTP & MCP'}
              </h3>
              <p className="mt-2 mb-0 text-[13.5px] leading-[1.8] text-[var(--ink-secondary)]">
                {lang === 'ja'
                  ? 'ブラウザ検索 UI、HTTP API、読み取り専用 MCP 4 ツールを 1 プロセスで提供。'
                  : 'Web UI, HTTP endpoints, and four read-only MCP tools in one process.'}
              </p>
            </div>
          </div>

          <div className="mt-14 grid gap-14 lg:grid-cols-12 lg:gap-12">
            {/* Profiles */}
            <div className="lg:col-span-5">
              <h2 className="text-[20px] font-bold tracking-[-0.02em] text-[var(--ink)]">
                {lang === 'ja' ? 'プロファイル' : 'Profiles'}
              </h2>

              <div className="mt-5 divide-y divide-[var(--rule)] border-t hairline">
                {[
                  {
                    name: 'Standard',
                    flag: '既定',
                    flagEn: 'default',
                    descJa:
                      '厳選した外部提供元（API キー不要の 35 公開 API・RSS）と Wikipedia 補完を使い、ローカル索引も統合',
                    descEn:
                      'Curated external providers (35 keyless APIs and RSS feeds) with Wikipedia autocomplete, plus local indexes',
                  },
                  {
                    name: 'Clean',
                    flag: '--profile clean',
                    flagEn: '--profile clean',
                    descJa:
                      'オフライン検索：ローカルのクロール索引と Wikipedia ダンプ索引のみ',
                    descEn:
                      'Offline search: local crawl and Wikipedia-dump indexes only',
                  },
                  {
                    name: 'Full',
                    flag: '--profile full',
                    flagEn: '--profile full',
                    descJa: '追加プロバイダ・Exa Search を有効化',
                    descEn: 'Adds opt-in providers and Exa Search',
                  },
                ].map((p) => (
                  <div key={p.name} className="py-4">
                    <div className="flex items-baseline justify-between gap-3">
                      <span className="text-[14.5px] font-bold text-[var(--ink)]">
                        {p.name}
                      </span>
                      <code className="font-mono-tech text-[12px] text-[var(--ink-muted)]">
                        {lang === 'ja' ? p.flag : p.flagEn}
                      </code>
                    </div>
                    <p className="mt-1 mb-0 text-[13.5px] leading-[1.7] text-[var(--ink-secondary)]">
                      {lang === 'ja' ? p.descJa : p.descEn}
                    </p>
                  </div>
                ))}
              </div>
            </div>

            {/* HTTP API & MCP */}
            <div id="api" className="lg:col-span-7">
              <h2 className="text-[20px] font-bold tracking-[-0.02em] text-[var(--ink)]">
                HTTP API / MCP
              </h2>

              <div className="mt-5 divide-y divide-[var(--rule)] border-t hairline">
                {[
                  [
                    'GET /search',
                    lang === 'ja'
                      ? '複数検索元の並列統合（JSON / CSV / RSS / HTML）'
                      : 'Merged search (JSON / CSV / RSS / HTML)',
                  ],
                  [
                    'GET /scrape',
                    lang === 'ja'
                      ? '本文 Markdown・リンク・SHA-256 抽出'
                      : 'Markdown, links, and SHA-256 extraction',
                  ],
                  [
                    'GET /crawl · /map',
                    lang === 'ja'
                      ? '上限付きクロール・URL 列挙'
                      : 'Bounded crawl and URL discovery',
                  ],
                  [
                    'GET /extract',
                    lang === 'ja'
                      ? 'JSON-LD・テーブル等の構造抽出'
                      : 'JSON-LD and table extraction',
                  ],
                  [
                    'GET · POST /research',
                    lang === 'ja'
                      ? '複数ソースの引用付きレポート（SSE / NDJSON）'
                      : 'Cited multi-source report (SSE / NDJSON)',
                  ],
                  [
                    'POST /mcp',
                    lang === 'ja'
                      ? '読み取り専用 4 ツール（search / read_page / scrape_page / research）'
                      : 'Four read-only tools: search, read_page, scrape_page, research',
                  ],
                  [
                    'SDK',
                    lang === 'ja'
                      ? 'Python・TypeScript・Rust クライアント'
                      : 'Python, TypeScript, and Rust clients',
                  ],
                ].map(([ep, desc]) => (
                  <div
                    key={ep}
                    className="flex flex-col gap-1 py-4 sm:flex-row sm:items-baseline sm:justify-between sm:gap-6"
                  >
                    <code className="font-mono-tech shrink-0 text-[13px] text-[var(--ink)]">
                      {ep}
                    </code>
                    <span className="text-[13.5px] text-[var(--ink-secondary)]">
                      {desc}
                    </span>
                  </div>
                ))}
              </div>
            </div>
          </div>
        </div>
      </section>

      {/* Band 4: Crisp dark install */}
      <section id="install" className="border-t hairline py-24 sm:py-32">
        <div className="mx-auto max-w-[760px] px-6 sm:px-8">
          <h2 className="text-[24px] font-bold tracking-[-0.025em] text-[var(--ink)] sm:text-[30px]">
            {lang === 'ja' ? 'インストール・起動コマンド' : 'Install and run'}
          </h2>

          <div className="os-panel mt-8 overflow-hidden rounded-xl">
            <div className="flex items-center justify-between border-b hairline bg-[var(--surface)] px-4 py-2.5">
              <div
                className="flex items-center gap-1"
                role="tablist"
                aria-label={lang === 'ja' ? 'インストール方法' : 'Install method'}
              >
                {INSTALL_TABS.map((t) => {
                  const active = t.id === installId;
                  return (
                    <button
                      key={t.id}
                      type="button"
                      role="tab"
                      id={`install-tab-${t.id}`}
                      aria-controls="install-panel"
                      aria-selected={active}
                      tabIndex={active ? 0 : -1}
                      onClick={() => setInstallId(t.id)}
                      onKeyDown={(event) =>
                        onTabKeyDown(
                          event,
                          INSTALL_TABS.map((tab) => tab.id),
                          t.id,
                          'install',
                          setInstallId,
                        )
                      }
                      className="font-mono-tech cursor-pointer rounded-md px-3 py-1.5 text-[12px] transition-colors"
                      style={{
                        backgroundColor: active ? 'var(--bg)' : 'transparent',
                        color: active ? 'var(--ink)' : 'var(--ink-muted)',
                      }}
                    >
                      {t.label}
                    </button>
                  );
                })}
              </div>

              <button
                type="button"
                onClick={() =>
                  copyText(`install-${activeInstall.id}`, activeInstall.cmd)
                }
                className="inline-flex cursor-pointer items-center gap-1.5 rounded-md px-2.5 py-1 text-[12px] text-[var(--ink-muted)] transition-colors hover:text-[var(--ink)]"
              >
                {copiedKey === `install-${activeInstall.id}` ? (
                  <Check className="h-3.5 w-3.5" style={{ color: 'var(--ok)' }} />
                ) : (
                  <Copy className="h-3.5 w-3.5" />
                )}
                <span>
                  {copiedKey === `install-${activeInstall.id}`
                    ? lang === 'ja'
                      ? 'コピー済'
                      : 'Copied'
                    : lang === 'ja'
                      ? 'コピー'
                      : 'Copy'}
                </span>
              </button>
            </div>

            <div
              id="install-panel"
              role="tabpanel"
              aria-labelledby={`install-tab-${installId}`}
              tabIndex={0}
            >
              <pre className="font-mono-tech m-0 overflow-x-auto bg-[var(--bg)] p-6 text-[13px] leading-[1.9] text-[var(--ink)]">
                {activeInstall.cmd}
              </pre>
            </div>
          </div>
        </div>
      </section>
    </>
  );
}
