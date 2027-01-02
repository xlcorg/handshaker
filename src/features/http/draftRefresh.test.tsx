import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import type {
  CollectionIpc,
  HttpBodyIpc,
  HttpTemplateIpc,
  SavedAuthConfigIpc,
} from "@/ipc/bindings";
import { TooltipProvider } from "@/components/ui/tooltip";

vi.mock("@/features/bodyview/BodyView", () => ({
  BodyView: ({ value }: { value: string }) => (
    <pre data-testid="body">{value}</pre>
  ),
}));
const api = vi.hoisted(() => ({
  collectionEdit: vi.fn(),
  envList: vi.fn().mockResolvedValue([]),
  varsResolve: vi.fn().mockResolvedValue({
    resolved: "",
    unresolved_vars: [],
    cycle_chain: null,
    dynamic_vars: [],
  }),
}));
vi.mock("@/ipc/client", () => ({ ...api, ipc: api }));
vi.mock("@/features/catalog/CatalogProvider", () => ({
  useCatalog: () => ({ tree: [] }),
}));

import { openSavedRequest } from "@/features/catalog/actions";
import { catalogEdits } from "@/features/catalog/catalogEdits";
import { installDraftAutosave } from "@/features/catalog/draftAutosave";
import { collection, savedHttpRequest } from "@/features/history/testFixtures";
import { FocusView } from "@/features/workflow/FocusView";
import { workflowStore } from "@/features/workflow/store";
import { messages } from "@/lib/messages";

const tabs = messages.http.tabs;
const modes = messages.http.body.mode;
const KEY = "c1/request/h1";

const apiKey = (env_var: string, prefix = "Key"): SavedAuthConfigIpc => ({
  kind: "env_var",
  env_var,
  header_name: "x-custom",
  prefix,
  environments: [],
});
const base = savedHttpRequest("h1");
const request = (patch: Partial<HttpTemplateIpc>) =>
  ({ ...base, template: { ...base.template, ...patch } }) as typeof base;
const withVar = (name: string, url_template = "https://original.test") =>
  request({
    url_template,
    auth: { kind: "override", config: apiKey(name) },
  });

let tree: CollectionIpc[];
let uninstall: () => void;
const imported = (saved: typeof base) =>
  act(() => catalogEdits.replaceTree([collection("c1", [saved])]));
const settle = (ms = 0) => act(() => vi.advanceTimersByTimeAsync(ms));
// The response panel has a Body tab too, after the request's own.
const openTab = (name: string) =>
  fireEvent.click(screen.getAllByRole("tab", { name })[0]);
const field = (value: string) => screen.getByDisplayValue(value);
const type = (from: string, to: string) =>
  fireEvent.change(field(from), { target: { value: to } });
const lastEdit = () => api.collectionEdit.mock.lastCall![1];

async function open(saved: typeof base) {
  tree = [collection("c1", [saved])];
  openSavedRequest("c1", saved);
  render(
    <TooltipProvider>
      <FocusView />
    </TooltipProvider>,
  );
  await settle();
}

beforeEach(() => {
  vi.useFakeTimers();
  api.collectionEdit.mockReset().mockResolvedValue(undefined);
  workflowStore.reset();
  catalogEdits.reset();
  catalogEdits.connect({
    tree: () => tree,
    apply: (next) => (tree = next),
    refresh: async () => true,
  });
  uninstall = installDraftAutosave();
});
afterEach(() => {
  uninstall();
  vi.useRealTimers();
});

describe("refreshing an open HTTP request", () => {
  it("shows imported auth and edits it from there", async () => {
    await open(withVar("ORIGINAL_VAR"));
    openTab(tabs.auth);
    const input = field("ORIGINAL_VAR");
    input.focus();

    const next = withVar("IMPORTED_VAR", "https://imported.test");
    imported(next);
    expect(field("IMPORTED_VAR")).toBe(input);
    expect(input).toHaveFocus();

    type("Key", "New");
    await settle(500);
    expect(lastEdit()).toMatchObject({
      base: next.template,
      next: {
        url_template: "https://imported.test",
        auth: { config: apiKey("IMPORTED_VAR", "New") },
      },
    });
  });

  it("drops conflicting auth input on an explicit reload", async () => {
    await open(withVar("ORIGINAL_VAR"));
    openTab(tabs.auth);
    type("ORIGINAL_VAR", "LOCAL_VAR");
    const next = withVar("IMPORTED_VAR");
    imported(next);
    expect(field("LOCAL_VAR")).toBeInTheDocument();
    expect(catalogEdits.status(KEY)).toBe("conflict");

    fireEvent.click(screen.getByText(messages.catalog.edits.reloadRequest));
    await settle();
    type("Key", "New");
    await settle(500);
    expect(api.collectionEdit).toHaveBeenCalledTimes(1);
    expect(lastEdit()).toMatchObject({
      base: next.template,
      next: { auth: { config: apiKey("IMPORTED_VAR", "New") } },
    });
  });

  it("drops rejected auth input when the saved value never changed", async () => {
    await open(withVar("ORIGINAL_VAR"));
    openTab(tabs.auth);
    api.collectionEdit.mockRejectedValueOnce({
      type: "Persistence",
      message: "disk",
    });
    type("ORIGINAL_VAR", "REJECTED_VAR");
    await settle(500);
    expect(catalogEdits.status(KEY)).toBe("failed");

    fireEvent.click(screen.getByText(messages.catalog.edits.reloadRequest));
    await settle();
    type("Key", "New");
    await settle(500);
    expect(lastEdit()).toMatchObject({
      next: { auth: { config: apiKey("ORIGINAL_VAR", "New") } },
    });
  });

  it("keeps the auth form through a save echo and an equal refresh", async () => {
    await open(withVar("ORIGINAL_VAR"));
    openTab(tabs.auth);
    // The saved header falls back to the default, the open field stays as typed.
    type("x-custom", " ");
    await settle(500);
    expect(catalogEdits.status(KEY)).toBe("saved");
    imported(structuredClone(tree[0].items[0]) as unknown as typeof base);
    expect(screen.getByPlaceholderText("x-api-key")).toHaveValue(" ");
  });

  it("does not bring back body text another writer removed", async () => {
    const json: HttpBodyIpc = { kind: "json", text: "old text" };
    await open(request({ body: json }));
    openTab(tabs.body);
    expect(screen.getByTestId("body")).toHaveTextContent("old text");
    imported(request({ body: { kind: "none" } }));
    fireEvent.click(screen.getByRole("radio", { name: modes.json }));
    expect(screen.getByTestId("body")).toBeEmptyDOMElement();
  });
});
