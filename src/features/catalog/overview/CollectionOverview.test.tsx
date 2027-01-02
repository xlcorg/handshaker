import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import type { ReactElement } from "react";
import { render, screen, fireEvent, act, cleanup, waitFor, within } from "@testing-library/react";
import { TooltipProvider } from "@/components/ui/tooltip";

import { bumpEnvRevision } from "@/features/envs/envRevision";

vi.mock("@/ipc/client", () => ({
  ipc: {
    collectionEdit: vi.fn().mockResolvedValue(undefined),
    envList: vi.fn().mockResolvedValue([]),
    varsResolve: vi.fn(async (t: string) => ({ resolved: t, unresolved_vars: [], cycle_chain: null })),
    openExternal: vi.fn().mockResolvedValue(undefined),
  },
}));

import { ipc } from "@/ipc/client";
import { catalogEdits } from "../catalogEdits";
import { CollectionOverview } from "./CollectionOverview";
import type { CollectionIpc, ItemIpc } from "@/ipc/bindings";
import { messages } from "@/lib/messages";

// CollectionTitle + the close button use the `Tooltip` wrapper, which needs a
// TooltipProvider ancestor (supplied globally in `main.tsx`). Wrap renders here.
function r(ui: ReactElement) {
  return render(<TooltipProvider>{ui}</TooltipProvider>);
}

function req(id: string, name: string): ItemIpc {
  return {
    type: "request",
    id,
    name,
    template: { protocol: "grpc", address_template: "h:443", service: "p.v1.S", method: "GetX", body_template: "{}", metadata: [], auth: { kind: "none" }, tls_override: null },
    last_used_at: null,
    use_count: 0,
  };
}

function collection(over: Partial<CollectionIpc> = {}): CollectionIpc {
  return {
    id: "c1", name: "My Col", items: [req("r1", "GetX")], variables: [["base", "x"]],
    auth: { kind: "none" }, default_tls: false, skip_tls_verify: false, pinned: false,
    description: null, created_at: 0, expanded: false, ...over,
  };
}

function props(over = {}) {
  return {
    collection: collection(),
    onSelectRequest: vi.fn(),
    onClose: vi.fn(),
    ...over,
  };
}

beforeEach(() => {
  vi.clearAllMocks();
  catalogEdits.reset();
});

/** Skip the typing delay and let the queue settle. */
const save = () => act(async () => void (await catalogEdits.flush()));
const lastEdit = () => vi.mocked(ipc.collectionEdit).mock.lastCall;

describe("CollectionOverview", () => {
  it("renders the Overview tab with the collection name and counts by default", () => {
    r(<CollectionOverview {...props()} />);
    expect(screen.getByText("My Col")).toBeInTheDocument();
    expect(screen.getByText(/1 request/)).toBeInTheDocument();
  });

  it("shows a request's use_count in the Overview request list", () => {
    const used: ItemIpc = {
      type: "request",
      id: "r2",
      name: "Used",
      template: { protocol: "grpc", address_template: "h:443", service: "p.v1.S", method: "GetX", body_template: "{}", metadata: [], auth: { kind: "none" }, tls_override: null },
      last_used_at: 1_700_000_000_000,
      use_count: 5,
    };
    r(<CollectionOverview {...props({ collection: collection({ items: [used] }) })} />);
    expect(screen.getByText(/5×/)).toBeInTheDocument();
  });

  it("clicking a request row calls onSelectRequest", () => {
    const p = props();
    r(<CollectionOverview {...p} />);
    fireEvent.click(screen.getByText("GetX"));
    expect(p.onSelectRequest).toHaveBeenCalledWith("c1", expect.objectContaining({ id: "r1" }));
  });

  it("toggling TLS saves both flags at once", async () => {
    r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getAllByRole("switch")[0]);
    await save();
    expect(lastEdit()).toEqual(["c1", {
      field: "tls",
      base: { default_tls: false, skip_tls_verify: false },
      next: { default_tls: true, skip_tls_verify: false },
    }, false]);
  });

  it("editing the description saves only the description", async () => {
    r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText(/Add a description/i)); // empty desc → add button
    fireEvent.change(screen.getByPlaceholderText(/Describe what this collection/i), {
      target: { value: "Order APIs" },
    });
    fireEvent.click(screen.getByText("Save"));
    await save();
    expect(lastEdit()).toEqual(["c1", { field: "description", base: null, next: "Order APIs" }, false]);
  });

  it("the Authorization tab checks the saved base before replacing auth", async () => {
    r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText("Authorization"));
    // SavedAuthEditor mounts here and fetches env names in an effect; let that
    // microtask settle inside act() before asserting.
    await act(async () => {});
    fireEvent.click(screen.getByText("Bearer"));
    await save();
    expect(lastEdit()).toEqual(["c1", {
      field: "auth",
      base: { kind: "none" },
      next: {
        kind: "env_var", env_var: "", header_name: "authorization", prefix: "Bearer ",
        environments: [],
      },
    }, false]);
  });

  it("the Variables tab preserves the base for conflict checks", async () => {
    r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText("Variables"));
    fireEvent.change(screen.getByDisplayValue("x"), { target: { value: "y" } });
    await save();
    expect(lastEdit()).toEqual(["c1", { field: "variables", base: [["base", "x"]], next: [["base", "y"]] }, false]);
  });

  it("removes a variable only through its row, never through a cleared name", async () => {
    r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText("Variables"));
    fireEvent.change(screen.getByDisplayValue("base"), { target: { value: "" } });
    await save();
    expect(ipc.collectionEdit).not.toHaveBeenCalled();
    expect(screen.getByTestId("overview-save-status")).toHaveTextContent(messages.catalog.edits.status.incomplete);

    fireEvent.change(screen.getByPlaceholderText("name"), { target: { value: "renamed" } });
    fireEvent.click(screen.getByLabelText("Remove variable"));
    await save();
    // The delete is sent on its own, after the rename it follows.
    expect(vi.mocked(ipc.collectionEdit).mock.calls).toEqual([
      ["c1", { field: "variables", base: [["base", "x"]], next: [["renamed", "x"]] }, false],
      ["c1", { field: "variables", base: [["renamed", "x"]], next: [] }, true],
    ]);
  });

  describe("variable rows without a unique name", () => {
    const vars = (...variables: [string, string][]) => {
      r(<CollectionOverview {...props({ collection: collection({ variables }) })} />);
      fireEvent.click(screen.getByText("Variables"));
    };
    const names = () => screen.getAllByPlaceholderText(messages.catalog.overview.variables.namePlaceholder);
    const values = () => screen.getAllByLabelText(messages.catalog.overview.variables.valueAria);
    const type = (input: HTMLElement, ...texts: string[]) =>
      texts.forEach((value) => fireEvent.change(input, { target: { value } }));
    const add = () => fireEvent.click(screen.getByText(messages.catalog.overview.variables.add));
    const leave = () => act(async () => void fireEvent.click(screen.getByText("Overview")));
    const sent = () =>
      vi.mocked(ipc.collectionEdit).mock.calls.map(([, edit, explicit]) => [edit.next, explicit]);
    const status = () => screen.getByTestId("overview-save-status").textContent;
    /** Hold the next save until the returned function replies to it. */
    const holdSave = () => {
      let reply!: () => void;
      vi.mocked(ipc.collectionEdit).mockReturnValueOnce(new Promise<void>((ok) => (reply = ok)));
      return () => act(async () => reply());
    };
    const { incomplete, saved } = messages.catalog.edits.status;

    it.each(["host", " host "])("a new row named %j never replaces the saved entry", async (name) => {
      vars(["host", "revised"], ["mode", "two"]);
      add();
      type(names()[2], name);
      await leave();
      expect(sent()).toEqual([]);
      expect(status()).toBe(incomplete);

      fireEvent.click(screen.getByText("Variables"));
      type(names()[2], "host2");
      await save();
      expect(sent()).toEqual([[[["host", "revised"], ["mode", "two"], ["host2", ""]], false]]);
      expect(status()).toBe(saved);
    });

    it.each([
      ["at once", ["host"]],
      ["letter by letter", ["", "h", "ho", "hos", "host"]],
    ])("renaming a row to a taken name %s keeps both saved entries", async (_, texts) => {
      vars(["host", "revised"], ["2", "two"]);
      type(names()[1], ...texts);
      await leave();
      expect(sent()).toEqual([]);
      expect(status()).toBe(incomplete);
    });

    it("clearing a name letter by letter keeps the saved name", async () => {
      vars(["base", "x"]);
      type(names()[0], "bas", "ba", "b", "");
      await leave();
      expect(sent()).toEqual([]);
      expect(status()).toBe(incomplete);
    });

    it("the typing delay leaves the duplicate out too", async () => {
      vi.useFakeTimers();
      try {
        vars(["host", "revised"], ["2", "two"]);
        type(names()[1], "host");
        await act(() => vi.advanceTimersByTimeAsync(5000));
        expect(sent()).toEqual([]);
        expect(status()).toBe(incomplete);
      } finally {
        vi.useRealTimers();
      }
    });

    it("saves the valid edits beside a duplicate", async () => {
      vars(["host", "old"], ["mode", "two"]);
      type(values()[0], "revised");
      add();
      type(names()[2], "fresh");
      type(values()[2], "1");
      add();
      type(names()[3], "host");
      type(values()[1], "three");
      add();
      type(names()[4], "fresh");
      await leave();
      expect(sent()).toEqual([[[["host", "revised"], ["mode", "three"], ["fresh", "1"]], false]]);
      expect(status()).toBe(incomplete);
    });

    it("a duplicate typed during a save leaves the sent entries alone", async () => {
      const reply = holdSave();
      vars(["host", "revised"], ["2", "two"]);
      type(names()[1], "hos");
      const flushed = catalogEdits.flush();
      await act(async () => {});
      type(names()[1], "host");
      await leave();
      await reply();
      expect(await flushed).toBe(false);
      expect(sent()).toEqual([[[["host", "revised"], ["hos", "two"]], false]]);
      expect(status()).toBe(incomplete);
    });

    it("a name still held by a cleared row stays with its saved entry", async () => {
      vars(["host", "revised"], ["mode", "two"]);
      type(names()[0], "");
      type(names()[1], "host");
      await leave();
      expect(sent()).toEqual([]);
      expect(status()).toBe(incomplete);
    });

    it("two rows can swap names", async () => {
      vars(["a", "1"], ["b", "2"]);
      type(names()[0], "b");
      type(names()[1], "a");
      await leave();
      expect(sent()).toEqual([[[["b", "1"], ["a", "2"]], false]]);
      expect(status()).toBe(saved);
    });

    const exits: [string, () => Promise<unknown>][] = [
      ["a tab change", leave],
      ["a full close", () => act(async () => cleanup())],
      ["the typing delay", () => act(() => vi.advanceTimersByTimeAsync(500))],
    ];
    const hostModes: [string, string][] = [["host", "revised"], ["mode", "two"]];

    describe.each(exits)("a name freed only while typing, then %s", (_, exit) => {
      beforeEach(() => void vi.useFakeTimers());
      afterEach(() => void vi.useRealTimers());

      it.each(["host", " host "])("a new row %j cannot take it from the saved entry", async (name) => {
        vars(["host", "revised"], ["2", "two"]);
        add();
        type(names()[2], name);
        await act(() => vi.advanceTimersByTimeAsync(750));
        type(names()[0], "t", "");
        await exit();
        expect(sent()).toEqual([]);
      });

      it("a renamed row cannot take it from the saved entry", async () => {
        vars(...hostModes);
        type(names()[0], "mode");
        type(names()[1], "t", "");
        await exit();
        expect(sent()).toEqual([]);
      });

      it("a value typed beside it does not pass to another saved name", async () => {
        vars(...hostModes);
        type(names()[0], "mode");
        type(names()[1], "t");
        type(values()[0], "new");
        type(names()[1], "");
        await exit();
        expect(sent()).toEqual([]);
      });

      it("a valid edit is still sent, with every saved entry", async () => {
        vars(...hostModes, ["port", "1"]);
        type(values()[2], "2");
        type(names()[0], "mode");
        type(names()[1], "t", "");
        await exit();
        expect(sent()).toEqual([[[...hostModes, ["port", "2"]], false]]);
      });

      it("a corrected name is sent", async () => {
        vars(...hostModes);
        type(names()[0], "mode");
        type(names()[1], "t", "", "kind");
        await exit();
        expect(sent()).toEqual([[[["mode", "revised"], ["kind", "two"]], false]]);
      });
    });

    it("names belong to the rows of the save in flight", async () => {
      const reply = holdSave();
      vars(...hostModes);
      type(names()[0], "mode");
      type(names()[1], "t");
      await leave();
      fireEvent.click(screen.getByText("Variables"));
      type(names()[1], "tx", "");
      type(names()[0], "");
      await reply();
      await leave();
      expect(sent()).toEqual([[[["mode", "revised"], ["t", "two"]], false]]);
      expect(status()).toBe(incomplete);
    });

    it("names belong to the rows of a delete that waits for its turn", async () => {
      const reply = holdSave();
      vars(...hostModes, ["port", "1"]);
      type(values()[2], "2");
      await leave();
      fireEvent.click(screen.getByText("Variables"));
      type(names()[0], "mode");
      type(names()[1], "t");
      fireEvent.click(screen.getAllByLabelText(messages.catalog.overview.variables.removeAria)[2]);
      type(names()[1], "tx", "");
      await reply();
      await leave();
      expect(sent()).toEqual([
        [[...hostModes, ["port", "2"]], false],
        [[["mode", "revised"], ["t", "two"], ["port", "2"]], false],
        [[["mode", "revised"], ["t", "two"]], true],
      ]);
      expect(status()).toBe(incomplete);
    });

    it("no order of edits repeats a name or loses a saved row", async () => {
      let seed = 1;
      const pick = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
      for (let run = 0; run < 20; run++) {
        vi.mocked(ipc.collectionEdit).mockClear();
        vars(["a", "1"], ["b", "2"], ["c", "3"]);
        const trail: string[] = [];
        for (let step = 0; step < 14; step++) {
          const rows = names();
          const row = pick(rows.length);
          const name = ["", "a", "b", "c", "t", " a "][pick(6)];
          const action = pick(8);
          trail.push(`${action}:${row}:${name}`);
          if (action === 0) add();
          else if (action === 1) await save();
          else if (action === 2) type(values()[row], `v${step}`);
          else type(rows[row], name);
        }
        await act(async () => cleanup());
        let count = 3;
        for (const [next] of sent() as [[string, string][], boolean][]) {
          expect([...new Map(next)], trail.join(" ")).toEqual(next);
          expect(next.length, trail.join(" ")).toBeGreaterThanOrEqual(count);
          count = next.length;
        }
        catalogEdits.reset();
      }
    });

    it("only the remove button gives the name to the other row", async () => {
      vars(["host", "revised"], ["2", "two"]);
      type(names()[1], "host");
      fireEvent.click(screen.getAllByLabelText(messages.catalog.overview.variables.removeAria)[0]);
      await save();
      expect(sent()).toEqual([[[["host", "two"]], true]]);
      expect(status()).toBe(saved);
    });
  });

  it("a stale reload of the same collection does not clobber a variable edit", () => {
    const view = r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText("Variables"));
    fireEvent.change(screen.getByDisplayValue("x"), { target: { value: "edited" } });
    view.rerender(
      <TooltipProvider>
        <CollectionOverview {...props({ collection: collection({ variables: [["base", "x"]] }) })} />
      </TooltipProvider>,
    );
    expect(screen.getByDisplayValue("edited")).toBeInTheDocument();
  });

  it("keeps a rejected variable edit when the collection changes underneath", async () => {
    const view = r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText("Variables"));
    vi.mocked(ipc.collectionEdit).mockRejectedValueOnce({ type: "CatalogConflict", message: "changed" });
    fireEvent.change(screen.getByDisplayValue("x"), { target: { value: "my edit" } });
    await save();
    view.rerender(
      <TooltipProvider>
        <CollectionOverview {...props({ collection: collection({ variables: [["base", "new"]] }) })} />
      </TooltipProvider>,
    );
    act(() => catalogEdits.replaceTree([collection({ variables: [["base", "new"]] })]));
    expect(screen.getByDisplayValue("my edit")).toBeInTheDocument();
    expect(screen.getByTestId("overview-save-status")).toHaveTextContent(messages.catalog.edits.status.conflict);
  });

  it("switching collections reseeds variable rows", async () => {
    const view = r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText("Variables"));
    fireEvent.change(screen.getByDisplayValue("x"), { target: { value: "edited" } });
    view.rerender(
      <TooltipProvider>
        <CollectionOverview
          {...props({
            collection: collection({ id: "c2", name: "Other", variables: [["other", "z"]] }),
          })}
        />
      </TooltipProvider>,
    );
    expect(screen.getByDisplayValue("z")).toBeInTheDocument();
    expect(screen.queryByDisplayValue("edited")).toBeNull();
    await save();
    expect(lastEdit()).toEqual(["c1", { field: "variables", base: [["base", "x"]], next: [["base", "edited"]] }, false]);
  });

  it("highlights a {{var}} value inline and shows its resolved value", async () => {
    vi.mocked(ipc.varsResolve).mockResolvedValue({
      resolved: "https://api.example.com",
      unresolved_vars: [],
      cycle_chain: null,
      dynamic_vars: [],
    });
    const p = props({ collection: collection({ variables: [["uri-root", "{{notes-api-root}}"]] }) });
    r(<CollectionOverview {...p} />);
    fireEvent.click(screen.getByText("Variables"));
    await waitFor(() =>
      expect(screen.getByText("{{notes-api-root}}").className).toContain("vh-resolved"),
    );
    expect(screen.getByText("https://api.example.com")).toBeInTheDocument(); // inline resolved value
    expect(ipc.varsResolve).toHaveBeenCalledWith("{{notes-api-root}}", {
      collection_id: null,
      collection_vars: { "uri-root": "{{notes-api-root}}" },
      env_vars: null,
    });
  });

  it("re-resolves the inline highlight when the environment is edited (envRevision bump)", async () => {
    // Active env initially lacks the referenced var → token highlights as an error.
    vi.mocked(ipc.varsResolve).mockResolvedValue({
      resolved: "{{notes-api-root}}",
      unresolved_vars: ["notes-api-root"],
      cycle_chain: null,
      dynamic_vars: [],
    });
    const p = props({ collection: collection({ variables: [["uri-root", "{{notes-api-root}}"]] }) });
    r(<CollectionOverview {...p} />);
    fireEvent.click(screen.getByText("Variables"));
    await waitFor(() =>
      expect(screen.getByText("{{notes-api-root}}").className).toContain("vh-error"),
    );

    // User adds the missing variable in the env editor and saves. Neither the
    // collection rows nor the active env NAME changed, so without the envRevision
    // signal the highlight would stay stale. The backend now resolves it.
    vi.mocked(ipc.varsResolve).mockResolvedValue({
      resolved: "https://api.example.com",
      unresolved_vars: [],
      cycle_chain: null,
      dynamic_vars: [],
    });
    act(() => bumpEnvRevision());
    await waitFor(() =>
      expect(screen.getByText("{{notes-api-root}}").className).toContain("vh-resolved"),
    );
  });

  describe("Links strip + edit dialog", () => {
    const links = [
      { name: "Grafana", url: "https://{{host}}/d/abc" },
      { name: "Logs", url: "https://logs.example" },
    ];

    it("renders the collection's links as chips in creation order", () => {
      r(<CollectionOverview {...props({ collection: collection({ links }) })} />);
      expect(screen.getByText("Grafana")).toBeInTheDocument();
      expect(screen.getByText("Logs")).toBeInTheDocument();
    });

    it("keeps the links grid out of the Overview tab body until the dialog opens", () => {
      r(<CollectionOverview {...props({ collection: collection({ links }) })} />);
      expect(screen.queryByLabelText("link name")).toBeNull();
    });

    it("adding a link via the dialog saves it when the dialog closes", async () => {
      r(<CollectionOverview {...props()} />);
      fireEvent.click(screen.getByText("Add link")); // empty-state ghost chip → dialog
      const dialog = screen.getByRole("dialog");
      fireEvent.click(within(dialog).getByText("Add link")); // seed a row inside the dialog
      fireEvent.change(within(dialog).getByLabelText("link name"), { target: { value: "Grafana" } });
      fireEvent.change(within(dialog).getByLabelText("link URL"), {
        target: { value: "https://grafana.example" },
      });
      expect(ipc.collectionEdit).not.toHaveBeenCalled();
      await act(async () => void fireEvent.click(within(dialog).getByText("Done")));
      expect(vi.mocked(ipc.collectionEdit).mock.calls).toEqual([
        ["c1", { field: "links", base: [], next: [{ name: "Grafana", url: "https://grafana.example" }] }, false],
      ]);
    });

    it("a stale reload of the same collection does not clobber a link edit", () => {
      const links = [{ name: "Grafana", url: "https://logs.example" }];
      const view = r(<CollectionOverview {...props({ collection: collection({ links }) })} />);
      fireEvent.click(screen.getByLabelText("Edit links"));
      const dialog = screen.getByRole("dialog");
      fireEvent.change(within(dialog).getByLabelText("link name"), {
        target: { value: "Dashboards" },
      });
      view.rerender(
        <TooltipProvider>
          <CollectionOverview
            {...props({
              collection: collection({
                links: [{ name: "Grafana", url: "https://logs.example" }],
              }),
            })}
          />
        </TooltipProvider>,
      );
      expect(screen.getAllByText("Dashboards").length).toBeGreaterThan(0);
      expect(screen.queryByText("Grafana")).toBeNull();
    });

    it("editing a link's name in the dialog persists the whole list, order kept", async () => {
      r(<CollectionOverview {...props({ collection: collection({ links }) })} />);
      fireEvent.click(screen.getByLabelText("Edit links")); // pencil
      const dialog = screen.getByRole("dialog");
      fireEvent.change(within(dialog).getAllByLabelText("link name")[0], {
        target: { value: "Dashboards" },
      });
      await save();
      expect(lastEdit()).toEqual(["c1", {
        field: "links",
        base: links,
        next: [{ name: "Dashboards", url: "https://{{host}}/d/abc" }, links[1]],
      }, false]);
    });

    it("deleting a link in the dialog persists the shortened list", async () => {
      r(<CollectionOverview {...props({ collection: collection({ links }) })} />);
      fireEvent.click(screen.getByLabelText("Edit links"));
      const dialog = screen.getByRole("dialog");
      fireEvent.click(within(dialog).getAllByLabelText("Remove link")[0]);
      await save();
      expect(lastEdit()).toEqual(["c1", { field: "links", base: links, next: [links[1]] }, true]);
    });

    it("a link with a blank name and URL is not persisted", async () => {
      r(<CollectionOverview {...props()} />);
      fireEvent.click(screen.getByText("Add link"));
      const dialog = screen.getByRole("dialog");
      fireEvent.click(within(dialog).getByText("Add link"));
      await save();
      expect(ipc.collectionEdit).not.toHaveBeenCalled();
    });

    it("a ready chip opens the RESOLVED url via the opener seam", async () => {
      vi.mocked(ipc.varsResolve).mockResolvedValue({
        resolved: "https://grafana.example/d/abc",
        unresolved_vars: [],
        cycle_chain: null,
        dynamic_vars: [],
      });
      r(<CollectionOverview {...props({ collection: collection({ links }) })} />);
      await waitFor(() =>
        expect(ipc.varsResolve).toHaveBeenCalledWith("https://{{host}}/d/abc", {
          collection_id: null,
          collection_vars: { base: "x" },
          env_vars: null,
        }),
      );
      const chip = screen.getByText("Grafana").closest("button") as HTMLButtonElement;
      await waitFor(() => expect(chip).toHaveAttribute("aria-disabled", "false"));
      fireEvent.click(chip);
      expect(ipc.openExternal).toHaveBeenCalledWith("https://grafana.example/d/abc");
    });
  });

  it("the close button calls onClose", () => {
    const p = props();
    r(<CollectionOverview {...p} />);
    fireEvent.click(screen.getByLabelText("close-overview"));
    expect(p.onClose).toHaveBeenCalledTimes(1);
  });
});
