import { describe, it, expect, vi, beforeEach } from "vitest";
import type { ReactElement } from "react";
import { render, screen, fireEvent, act, waitFor, within } from "@testing-library/react";
import { TooltipProvider } from "@/components/ui/tooltip";

import { bumpEnvRevision } from "@/features/envs/envRevision";

vi.mock("@/ipc/client", () => ({
  ipc: {
    collectionUpsert: vi.fn().mockResolvedValue(undefined),
    collectionSetVariables: vi.fn().mockResolvedValue(undefined),
    collectionSetNodeAuth: vi.fn().mockResolvedValue(undefined),
    envList: vi.fn().mockResolvedValue([]),
    varsResolve: vi.fn(async (t: string) => ({ resolved: t, unresolved_vars: [], cycle_chain: null })),
    openExternal: vi.fn().mockResolvedValue(undefined),
  },
}));

import { ipc } from "@/ipc/client";
import { CollectionOverview } from "./CollectionOverview";
import type { CollectionIpc, ItemIpc } from "@/ipc/bindings";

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
    id: "c1", name: "My Col", items: [req("r1", "GetX")], variables: { base: "x" },
    auth: { kind: "none" }, default_tls: false, skip_tls_verify: false, pinned: false,
    description: null, created_at: 0, expanded: false, ...over,
  };
}

function props(over = {}) {
  return {
    collection: collection(),
    onChanged: vi.fn(),
    onSelectRequest: vi.fn(),
    onClose: vi.fn(),
    ...over,
  };
}

beforeEach(() => vi.clearAllMocks());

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

  it("toggling TLS persists via collectionUpsert", () => {
    r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getAllByRole("switch")[0]);
    expect(ipc.collectionUpsert).toHaveBeenCalledWith(
      expect.objectContaining({ id: "c1", default_tls: true }),
      expect.objectContaining({ id: "c1" }),
    );
  });

  it("editing the description persists via collectionUpsert", () => {
    r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText(/Add a description/i)); // empty desc → add button
    fireEvent.change(screen.getByPlaceholderText(/Describe what this collection/i), {
      target: { value: "Order APIs" },
    });
    fireEvent.click(screen.getByText("Save"));
    expect(ipc.collectionUpsert).toHaveBeenCalledWith(
      expect.objectContaining({ id: "c1", description: "Order APIs" }),
      expect.objectContaining({ id: "c1" }),
    );
  });

  it("the Authorization tab checks the saved base before replacing auth", async () => {
    r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText("Authorization"));
    // SavedAuthEditor mounts here and fetches env names in an effect; let that
    // microtask settle inside act() before asserting.
    await act(async () => {});
    fireEvent.click(screen.getByText("Bearer"));
    expect(ipc.collectionUpsert).toHaveBeenCalledWith(
      expect.objectContaining({ auth: {
        kind: "env_var", env_var: "", header_name: "authorization", prefix: "Bearer ",
        environments: [],
      } }),
      expect.objectContaining({ auth: { kind: "none" } }),
    );
  });

  it("the Variables tab preserves the base for conflict checks", () => {
    r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText("Variables"));
    fireEvent.change(screen.getByDisplayValue("x"), { target: { value: "y" } });
    expect(ipc.collectionUpsert).toHaveBeenCalledWith(expect.objectContaining({variables: {base:"y"}}), expect.objectContaining({variables: {base:"x"}}), false);
  });

  it("distinguishes removing a variable row from clearing its name", () => {
    r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText("Variables"));
    fireEvent.change(screen.getByDisplayValue("base"), { target: { value: "" } });
    expect(ipc.collectionUpsert).toHaveBeenLastCalledWith(
      expect.objectContaining({ variables: {} }), expect.anything(), false,
    );
    fireEvent.change(screen.getByPlaceholderText("name"), { target: { value: "base" } });
    fireEvent.click(screen.getByLabelText("Remove variable"));
    expect(ipc.collectionUpsert).toHaveBeenLastCalledWith(
      expect.objectContaining({ variables: {} }), expect.anything(), true,
    );
  });

  it("a stale reload of the same collection does not clobber a variable edit", () => {
    const view = r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText("Variables"));
    fireEvent.change(screen.getByDisplayValue("x"), { target: { value: "edited" } });
    view.rerender(
      <TooltipProvider>
        <CollectionOverview {...props({ collection: collection({ variables: { base: "x" } }) })} />
      </TooltipProvider>,
    );
    expect(screen.getByDisplayValue("edited")).toBeInTheDocument();
  });

  it("reseeds a restored collection without dropping pending variable edits", async () => {
    const view = r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText("Variables"));
    const restore = (value: string, revision: number) => view.rerender(
      <TooltipProvider>
        <CollectionOverview {...props({ collection: collection({ variables: { base: value } }) })} restoreRevision={revision} />
      </TooltipProvider>,
    );
    restore("restored", 1);
    expect(screen.getByDisplayValue("restored")).toBeInTheDocument();

    vi.mocked(ipc.collectionUpsert).mockRejectedValueOnce(new Error("conflict"));
    fireEvent.change(screen.getByDisplayValue("restored"), { target: { value: "my edit" } });
    await act(async () => {});
    restore("new version", 2);
    expect(screen.getByDisplayValue("my edit")).toBeInTheDocument();
  });

  it("switching collections reseeds variable rows", () => {
    const view = r(<CollectionOverview {...props()} />);
    fireEvent.click(screen.getByText("Variables"));
    fireEvent.change(screen.getByDisplayValue("x"), { target: { value: "edited" } });
    view.rerender(
      <TooltipProvider>
        <CollectionOverview
          {...props({
            collection: collection({ id: "c2", name: "Other", variables: { other: "z" } }),
          })}
        />
      </TooltipProvider>,
    );
    expect(screen.getByDisplayValue("z")).toBeInTheDocument();
    expect(screen.queryByDisplayValue("edited")).toBeNull();
  });

  it("highlights a {{var}} value inline and shows its resolved value", async () => {
    vi.mocked(ipc.varsResolve).mockResolvedValue({
      resolved: "https://api.example.com",
      unresolved_vars: [],
      cycle_chain: null,
      dynamic_vars: [],
    });
    const p = props({ collection: collection({ variables: { "uri-root": "{{notes-api-root}}" } }) });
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
    const p = props({ collection: collection({ variables: { "uri-root": "{{notes-api-root}}" } }) });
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

    it("adding a link via the dialog persists it via collectionUpsert", () => {
      r(<CollectionOverview {...props()} />);
      fireEvent.click(screen.getByText("Add link")); // empty-state ghost chip → dialog
      const dialog = screen.getByRole("dialog");
      fireEvent.click(within(dialog).getByText("Add link")); // seed a row inside the dialog
      fireEvent.change(within(dialog).getByLabelText("link name"), { target: { value: "Grafana" } });
      fireEvent.change(within(dialog).getByLabelText("link URL"), {
        target: { value: "https://grafana.example" },
      });
      expect(ipc.collectionUpsert).toHaveBeenLastCalledWith(
        expect.objectContaining({
          id: "c1",
          links: [{ name: "Grafana", url: "https://grafana.example" }],
        }),
        expect.objectContaining({ id: "c1" }),
        false,
      );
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

    it("editing a link's name in the dialog persists the whole list, order kept", () => {
      r(<CollectionOverview {...props({ collection: collection({ links }) })} />);
      fireEvent.click(screen.getByLabelText("Edit links")); // pencil
      const dialog = screen.getByRole("dialog");
      fireEvent.change(within(dialog).getAllByLabelText("link name")[0], {
        target: { value: "Dashboards" },
      });
      expect(ipc.collectionUpsert).toHaveBeenCalledWith(
        expect.objectContaining({
          links: [{ name: "Dashboards", url: "https://{{host}}/d/abc" }, links[1]],
        }),
        expect.objectContaining({ id: "c1" }),
        false,
      );
    });

    it("deleting a link in the dialog persists the shortened list", () => {
      r(<CollectionOverview {...props({ collection: collection({ links }) })} />);
      fireEvent.click(screen.getByLabelText("Edit links"));
      const dialog = screen.getByRole("dialog");
      fireEvent.click(within(dialog).getAllByLabelText("Remove link")[0]);
      expect(ipc.collectionUpsert).toHaveBeenCalledWith(
        expect.objectContaining({ links: [links[1]] }),
        expect.objectContaining({ id: "c1" }),
        true,
      );
    });

    it("a link with a blank name and URL is not persisted", () => {
      r(<CollectionOverview {...props()} />);
      fireEvent.click(screen.getByText("Add link"));
      const dialog = screen.getByRole("dialog");
      fireEvent.click(within(dialog).getByText("Add link"));
      expect(ipc.collectionUpsert).toHaveBeenCalledWith(expect.objectContaining({ links: [] }), expect.objectContaining({ id: "c1" }), false);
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
