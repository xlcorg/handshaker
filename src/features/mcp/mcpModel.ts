import type { McpBinaryPathIpc } from "@/ipc/bindings";

export const MCP_TIMEOUT_MIN_MS = 1_000;
export const MCP_TIMEOUT_MAX_MS = 300_000;
export const MCP_RESPONSE_MIN_BYTES = 1_024;
export const MCP_RESPONSE_MAX_BYTES = 4_194_304;

export function clampTimeoutMs(ms: number): number {
  if (!Number.isFinite(ms)) return MCP_TIMEOUT_MIN_MS;
  return Math.min(
    MCP_TIMEOUT_MAX_MS,
    Math.max(MCP_TIMEOUT_MIN_MS, Math.round(ms)),
  );
}

export function clampResponseBytes(bytes: number): number {
  if (!Number.isFinite(bytes)) return MCP_RESPONSE_MIN_BYTES;
  return Math.min(
    MCP_RESPONSE_MAX_BYTES,
    Math.max(MCP_RESPONSE_MIN_BYTES, Math.round(bytes)),
  );
}

/** Seconds field → milliseconds, clamped to 1s … 300s. */
export function timeoutMsFromSeconds(raw: string): number | null {
  const seconds = Number(raw);
  if (!Number.isFinite(seconds)) return null;
  return clampTimeoutMs(seconds * 1000);
}

/** KiB field → bytes, clamped to 1 KiB … 4096 KiB. */
export function bytesFromKib(raw: string): number | null {
  const kib = Number(raw);
  if (!Number.isFinite(kib)) return null;
  return clampResponseBytes(kib * 1024);
}

/** Split a comma- or newline-separated header list. Blank and duplicate names drop. */
export function parseRedactedHeaders(text: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of text.split(/[\n,]/)) {
    const trimmed = part.trim();
    if (!trimmed) continue;
    const key = trimmed.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(trimmed);
  }
  return out;
}

/** `.cursor/mcp.json` body. `--data-dir` is included only for a non-default directory. */
export function mcpCursorSnippet(binary: McpBinaryPathIpc): string {
  const server: { command: string; args?: string[] } = { command: binary.path };
  if (!binary.data_dir_is_default) {
    server.args = ["--data-dir", binary.data_dir];
  }
  return JSON.stringify({ mcpServers: { handshaker: server } }, null, 2);
}
