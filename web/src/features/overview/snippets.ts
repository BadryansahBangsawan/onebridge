import type { ApiKey } from "../../lib/api";

export type ClientTab = "9router" | "omp" | "claude" | "curl" | "mcp";

export interface SnippetSpec {
  id: ClientTab;
  label: string;
  caption: string;
  code: string;
}

/** Strips trailing slashes so joined paths stay clean. */
export function normalizeBase(apiBase: string): string {
  return apiBase.trim().replace(/\/+$/, "");
}

/** Derives the root origin+prefix before `/v1`, e.g. `http://127.0.0.1:20140/v1` -> `http://127.0.0.1:20140`. */
export function apiOrigin(apiBase: string): string {
  const clean = normalizeBase(apiBase);
  return clean.endsWith("/v1") ? clean.slice(0, -3) : clean;
}

/** Never prints a real secret — only a non-sensitive masked placeholder built from the key's id/name. */
export function maskedKeyToken(key: ApiKey | null): string {
  if (!key) return "<create-key-in-settings>";
  const tail = key.id.replace(/[^a-zA-Z0-9]/g, "").slice(-4);
  return tail ? `ob_····${tail}` : `<key:${key.name}>`;
}

export function buildClientSnippets({
  apiBase,
  key,
  sampleCombo,
  sampleAuto,
  sampleModel,
}: {
  apiBase: string;
  key: ApiKey | null;
  sampleCombo?: string;
  sampleAuto?: string;
  sampleModel?: string;
}): SnippetSpec[] {
  const base = normalizeBase(apiBase);
  const origin = apiOrigin(base);
  const token = maskedKeyToken(key);
  const keyNote = key ? ` # key: ${key.name}` : "";
  const combo = sampleCombo ? `combo:${sampleCombo}` : "combo:coding-free";
  const auto = sampleAuto ?? "auto/coding";
  const model = sampleModel ?? "gemini/gemini-2.5-pro";

  return [
    {
      id: "9router",
      label: "9Router",
      caption: "9Router upstream node config (drop-in replacement)",
      code: [
        `Base URL:   ${base}`,
        `API Key:    ${token}${keyNote}`,
        `Models:     ${combo}, ${auto}`,
        `            ${model}`,
        "",
        "# Or per-provider compat URL (no prefix rewrite):",
        `# ${origin}/p/gemini/v1`,
      ].join("\n"),
    },
    {
      id: "omp",
      label: "omp",
      caption: "omp OpenAI-compatible provider entry",
      code: [
        `export OPENAI_BASE_URL="${base}"`,
        `export OPENAI_API_KEY="${token}"${keyNote}`,
        "",
        `# Use a combo, auto profile, or provider/model id:`,
        `omp --model "${auto}"`,
      ].join("\n"),
    },
    {
      id: "claude",
      label: "Claude / Cursor",
      caption: "OpenAI-compatible custom endpoint settings",
      code: JSON.stringify(
        {
          baseURL: base,
          apiKey: token,
          model: combo,
          fallbackModel: auto,
        },
        null,
        2,
      ),
    },
    {
      id: "curl",
      label: "curl",
      caption: "Quick chat completion check from your terminal",
      code: [
        `curl ${base}/chat/completions \\`,
        `  -H "Authorization: Bearer ${token}" \\`,
        `  -H "Content-Type: application/json" \\`,
        `  -d '{"model":"${auto}","messages":[{"role":"user","content":"ping"}]}'`,
      ].join("\n"),
    },
    {
      id: "mcp",
      label: "MCP (/mcp)",
      caption: "Streamable HTTP MCP server endpoint (requires mcp scope)",
      code: JSON.stringify(
        {
          mcpServers: {
            onebridge: {
              url: `${origin}/mcp`,
              headers: {
                Authorization: `Bearer ${token}`,
              },
            },
          },
        },
        null,
        2,
      ),
    },
  ];
}
