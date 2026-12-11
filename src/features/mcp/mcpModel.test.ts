import { describe, expect, it } from "vitest";
import {
  bytesFromKib,
  mcpCursorSnippet,
  parseRedactedHeaders,
  timeoutMsFromSeconds,
} from "./mcpModel";

describe("mcp config helpers", () => {
  it("clamps timeout seconds and response KiB", () => {
    expect(timeoutMsFromSeconds("0")).toBe(1_000);
    expect(timeoutMsFromSeconds("15")).toBe(15_000);
    expect(timeoutMsFromSeconds("300")).toBe(300_000);
    expect(timeoutMsFromSeconds("999")).toBe(300_000);
    expect(timeoutMsFromSeconds("nope")).toBeNull();

    expect(bytesFromKib("0")).toBe(1_024);
    expect(bytesFromKib("64")).toBe(65_536);
    expect(bytesFromKib("4096")).toBe(4_194_304);
    expect(bytesFromKib("9000")).toBe(4_194_304);
  });

  it("dedupes header names and drops blanks", () => {
    expect(
      parseRedactedHeaders("  X-Token , x-token\n\nX-Request-Id, "),
    ).toEqual(["X-Token", "X-Request-Id"]);
  });

  it("omits --data-dir when the directory is the platform default", () => {
    const withDir = mcpCursorSnippet({
      path: "/opt/handshaker-mcp",
      data_dir: "/tmp/hs",
      data_dir_is_default: false,
    });
    expect(JSON.parse(withDir)).toEqual({
      mcpServers: {
        handshaker: {
          command: "/opt/handshaker-mcp",
          args: ["--data-dir", "/tmp/hs"],
        },
      },
    });

    const plain = mcpCursorSnippet({
      path: "handshaker-mcp",
      data_dir: "/home/me/.local/share/dev.handshaker.app",
      data_dir_is_default: true,
    });
    expect(JSON.parse(plain)).toEqual({
      mcpServers: { handshaker: { command: "handshaker-mcp" } },
    });
  });
});
