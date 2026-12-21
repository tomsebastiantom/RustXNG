# Stability and compatibility policy

From v1.0.0, RustXNG freezes the public contracts below and follows Semantic
Versioning for them. Everything listed here is guaranteed stable; anything not
listed is implementation detail and may change in any release.

## The v1.0.0 public contract freeze

| Surface | Frozen contract | Guarded by |
| --- | --- | --- |
| HTTP API | [openapi.yaml](openapi.yaml) — routes, parameters, response schemas, status codes | `tools/test_openapi.py` |
| MCP tools | The 4 tools `search`, `read_page`, `scrape_page`, `research` with their input/output schemas | `tools/test_mcp_interop.py` |
| MCP output | Budget and content-trust rules in [AGENT-OUTPUT.md](AGENT-OUTPUT.md) | `tools/test_mcp_interop.py` |
| CLI | Flags, subcommands, profiles and exit codes in [CLI.md](CLI.md) | release smoke tests |
| Settings file | The `settings.toml` layout, versioned by `settings_schema_version` | `--check-config` |
| Local index | Index schema v4 (Tantivy); see [LOCAL-INDEX.md](LOCAL-INDEX.md) | `rustxng-index verify` / `migrate` |
| SDKs | Python and TypeScript clients tracking the crate version | `sdk/*/tests`, CI |

Concretely frozen at v1.0.0:

- Every route, query parameter, JSON field and status code in
  [openapi.yaml](openapi.yaml), including the SearXNG-compatible
  `/search?format=json` shape and the extensions `/map`, `/extract`, `/scrape`,
  `/crawl`, `/research`, `/mcp`, `/metrics`, `/healthz`, `/readyz`, `/config`,
  `/stats/errors`.
- The MCP tool names, argument schemas and output shapes, the protocol versions
  `2025-06-18` / `2025-03-26`, and the Streamable HTTP transport behavior
  (session id, 202 notifications, 401/403/405/406/415/429 status codes).
- The CLI: `rustxng`, `rustxng mcp`, `rustxng-index <command>`,
  `rustxng-wikidump` — flags and exit codes as documented in [CLI.md](CLI.md).
- `settings_schema_version`: the settings file format is versioned; v1.0.0
  freezes the current layout. New optional keys may appear in minor releases;
  removing or changing the meaning of a key requires a major release and a
  migration note in [MIGRATION.md](MIGRATION.md).
- Local index schema v4: indexes at schema v3 remain readable; `migrate`
  upgrades them. Schemas below v3 require a re-crawl.

## SemVer policy

- `MAJOR` (1.x → 2.x): breaking changes to any frozen surface above.
- `MINOR` (1.x → 1.y): additive, backwards-compatible changes — new optional
  parameters, new response fields, new MCP tools, new CLI flags, new optional
  settings keys.
- `PATCH` (1.x.y): bug fixes with no contract change.

The `0.x` line (0.40–0.70) carried no stability guarantee; breaking changes were
allowed in any release. See [MIGRATION.md](MIGRATION.md) for what changed on the
way to 1.0.0.

## Deprecation policy

- A feature, parameter, tool or settings key may be marked deprecated in a
  minor release. Deprecated surfaces keep working for at least one full minor
  cycle after the release that marks them.
- Every deprecation is announced in `CHANGELOG.md` and in
  [MIGRATION.md](MIGRATION.md) with the replacement.
- Removal happens only in a major release, never in a patch release.

## How the freeze is enforced

- `tools/test_openapi.py` fails CI when the spec and the Rust handlers drift
  apart (parameters, schemas, enums, limits, routes in both directions).
- `tools/test_mcp_interop.py` fails CI when the MCP tool list, schemas or
  transport behavior change shape.
- `tools/test_docs_consistency.py` keeps version markers in the spec, SDKs and
  release manifest in agreement with `Cargo.toml`.
- The release workflow verifies artifacts, checksums, SBOM and provenance
  before publishing; see [OPERATIONS.md](OPERATIONS.md).
