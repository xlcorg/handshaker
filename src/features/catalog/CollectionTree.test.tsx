import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, fireEvent, createEvent, act } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { createRef, useState } from "react";
import type { CollectionIpc, ItemIpc } from "@/ipc/bindings";
import { CollectionTree, type CollectionTreeProps, type CollectionTreeHandle } from "./CollectionTree";
import { SidebarProvider } from "@/components/ui/sidebar";

function renderWithSidebar(ui: React.ReactElement) {
  return render(<SidebarProvider>{ui}</SidebarProvider>);
}

function req(id: string): Extract<ItemIpc, { type: "request" }> {
  return {
    type: "request",
    id,
    name: id,
    template: { protocol: "grpc", address_template: "h", service: "s", method: "m", body_template: "{}", metadata: [], auth: { kind: "none" }, tls_override: null },
    last_used_at: null,
    use_count: 0,
  };
}
function col(id: string, items: ItemIpc[]): CollectionIpc {
  return {
    id, name: id, items, variables: {}, auth: { kind: "none" }, default_tls: false,
    skip_tls_verify: false, pinned: false, description: null, created_at: 0, expanded: false,
  };
}

function makeProps(over: Partial<CollectionTreeProps> = {}): CollectionTreeProps {
  return {
    collections: [col("c1", [req("r1")]), col("c2", [])],
    filterActive: false,
    activeItemId: null,
    activeCollectionId: null,
    editingId: null,
    onEditingChange: vi.fn(),
    onOpenRequest: vi.fn(),
    onOpenCollection: vi.fn(),
    onRenameItem: vi.fn(),
    onRenameCollection: vi.fn(),
    onDuplicateItem: vi.fn(),
    onDeleteItem: vi.fn(),
    onDeleteCollection: vi.fn(),
    onExportCollection: vi.fn(),
    onVersionHistory: vi.fn(),
    onAddRequest: vi.fn(),
    onAddHttpRequest: vi.fn(),
    onAddFolder: vi.fn(),
    onSetPinned: vi.fn(),
    onMoveItem: vi.fn(),
    onMoveItemAcross: vi.fn(),
    onSetExpanded: vi.fn(),
    ...over,
  };
}

function setup(over: Partial<CollectionTreeProps> = {}) {
  const props = makeProps(over);
  renderWithSidebar(<CollectionTree {...props} />);
  return props;
}

describe("CollectionTree arrow navigation", () => {
  it("ArrowDown moves focus through visible nodes; ArrowRight expands a collection", () => {
    setup();
    const tree = screen.getByLabelText("collections-tree");
    fireEvent.keyDown(tree, { key: "ArrowDown" }); // focus c1
    fireEvent.keyDown(tree, { key: "ArrowRight" }); // expand c1
    expect(screen.getByText("r1")).toBeTruthy();
  });

  it("Enter on a focused request opens it", () => {
    const props = setup();
    const tree = screen.getByLabelText("collections-tree");
    fireEvent.keyDown(tree, { key: "ArrowDown" }); // c1
    fireEvent.keyDown(tree, { key: "ArrowRight" }); // expand
    fireEvent.keyDown(tree, { key: "ArrowDown" }); // r1
    fireEvent.keyDown(tree, { key: "Enter" });
    expect(props.onOpenRequest).toHaveBeenCalledWith("c1", expect.objectContaining({ id: "r1" }));
  });

  it("F2 on a focused node requests rename via onEditingChange", () => {
    const props = setup();
    const tree = screen.getByLabelText("collections-tree");
    fireEvent.keyDown(tree, { key: "ArrowDown" }); // c1
    fireEvent.keyDown(tree, { key: "F2" });
    expect(props.onEditingChange).toHaveBeenCalledWith("c1");
  });

  it("hiding the focused child drops its focus; ArrowDown then re-focuses the first node", () => {
    const onEditingChange = vi.fn();
    const base: CollectionTreeProps = {
      collections: [col("c1", [req("r1")])],
      filterActive: true, // expands all, so r1 is a visible (focusable) row
      activeItemId: null,
      activeCollectionId: null,
      editingId: null,
      onEditingChange,
      onOpenRequest: vi.fn(),
      onOpenCollection: vi.fn(),
      onRenameItem: vi.fn(),
      onRenameCollection: vi.fn(),
      onDuplicateItem: vi.fn(),
      onDeleteItem: vi.fn(),
      onDeleteCollection: vi.fn(),
      onExportCollection: vi.fn(),
      onVersionHistory: vi.fn(),
      onAddRequest: vi.fn(),
      onAddHttpRequest: vi.fn(),
      onAddFolder: vi.fn(),
      onSetPinned: vi.fn(),
      onMoveItem: vi.fn(),
      onMoveItemAcross: vi.fn(),
      onSetExpanded: vi.fn(),
    };
    const { rerender } = renderWithSidebar(<CollectionTree {...base} />);
    const tree = screen.getByLabelText("collections-tree");
    fireEvent.keyDown(tree, { key: "ArrowDown" }); // focus c1
    fireEvent.keyDown(tree, { key: "ArrowDown" }); // focus r1

    // SidebarShell now passes a filtered list where r1 is gone: the focused node
    // is no longer visible, so the effect must clear focus on the SAME instance.
    rerender(
      <SidebarProvider>
        <CollectionTree {...base} collections={[col("c1", [])]} />
      </SidebarProvider>,
    );

    // Focus cleared -> ArrowDown lands on the first node (c1), not a stale index.
    fireEvent.keyDown(tree, { key: "ArrowDown" });
    fireEvent.keyDown(tree, { key: "F2" });
    expect(onEditingChange).toHaveBeenLastCalledWith("c1");
  });
});

describe("CollectionTree scroll container", () => {
  it("renders the tree inside a ScrollArea viewport", () => {
    setup();
    const tree = screen.getByLabelText("collections-tree");
    expect(tree.getAttribute("role")).toBe("tree");
    expect(tree.closest("[data-slot='scroll-area-viewport']")).toBeTruthy();
  });
});

describe("CollectionTree filter", () => {
  it("treats everything as expanded when filtering", () => {
    setup({ filterActive: true });
    expect(screen.getByText("r1")).toBeTruthy();
  });
});

describe("CollectionTree active-row highlight", () => {
  it("marks the active request row with data-active", () => {
    setup({ collections: [col("c1", [req("r1"), req("r2")])], filterActive: true, activeItemId: "r1" });
    const r1 = document.querySelector('[data-node-id="r1"]');
    const r2 = document.querySelector('[data-node-id="r2"]');
    expect(r1?.getAttribute("data-active")).toBe("true");
    expect(r2?.getAttribute("data-active")).not.toBe("true");
  });
});

describe("CollectionTree confirm-delete", () => {
  it("request-delete from a row menu opens the confirm dialog, and confirming calls onDeleteItem", async () => {
    const user = userEvent.setup({ pointerEventsCheck: 0 });
    const props = setup({ collections: [col("c1", [req("r1")])] });
    const tree = screen.getByLabelText("collections-tree");
    fireEvent.keyDown(tree, { key: "ArrowDown" });
    fireEvent.keyDown(tree, { key: "ArrowRight" });
    const moreButtons = screen.getAllByLabelText("More options");
    await user.click(moreButtons[moreButtons.length - 1]);
    await user.click(await screen.findByText("Delete")); // menu item
    fireEvent.click(await screen.findByRole("button", { name: "Delete" })); // confirm dialog
    expect(props.onDeleteItem).toHaveBeenCalledWith("c1", "r1");
  });
});

function folder(id: string, items: ItemIpc[] = []): Extract<ItemIpc, { type: "folder" }> {
  return { type: "folder", id, name: id, items, expanded: false };
}

function renderTree(collections: CollectionIpc[]) {
  const onMoveItem = vi.fn();
  const onMoveItemAcross = vi.fn();
  setup({ collections, filterActive: true, onMoveItem, onMoveItemAcross });
  return { onMoveItem, onMoveItemAcross };
}

const rowOf = (id: string) => document.querySelector(`[data-node-id="${id}"]`) as HTMLElement;

// jsdom's DragEvent ignores `clientY` from the init dict, so define it explicitly
// on the event before dispatch (otherwise zoneFromPointer sees NaN).
function dragOverAt(el: HTMLElement, clientY: number) {
  const ev = createEvent.dragOver(el);
  Object.defineProperty(ev, "clientY", { value: clientY });
  fireEvent(el, ev);
}
function dropAt(el: HTMLElement, clientY: number) {
  const ev = createEvent.drop(el);
  Object.defineProperty(ev, "clientY", { value: clientY });
  fireEvent(el, ev);
}

describe("CollectionTree drag-and-drop", () => {
  let rectSpy: ReturnType<typeof vi.spyOn>;
  beforeEach(() => {
    rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockReturnValue({ top: 0, height: 100, bottom: 100, left: 0, right: 0, width: 0, x: 0, y: 0, toJSON: () => ({}) } as DOMRect);
  });
  afterEach(() => rectSpy.mockRestore());

  it("reorders a request after a sibling (same collection)", () => {
    const { onMoveItem } = renderTree([col("c1", [folder("f1"), req("r3"), req("r4")])]);
    fireEvent.dragStart(rowOf("r3"));
    dropAt(rowOf("r4"), 90);
    expect(onMoveItem).toHaveBeenCalledWith("c1", "r3", null, 2);
  });

  it("drops a request into a folder", () => {
    const { onMoveItem } = renderTree([col("c1", [folder("f1"), req("r3")])]);
    fireEvent.dragStart(rowOf("r3"));
    dropAt(rowOf("f1"), 50);
    expect(onMoveItem).toHaveBeenCalledWith("c1", "r3", "f1", 0);
  });

  it("moves a request across collections via the collection header", () => {
    const { onMoveItemAcross } = renderTree([col("c1", [req("r3")]), col("c2", [])]);
    fireEvent.dragStart(rowOf("r3"));
    dropAt(rowOf("c2"), 5);
    expect(onMoveItemAcross).toHaveBeenCalledWith("c1", "r3", "c2", null, 0);
  });

  it("sets data-drop on the hovered row during dragover", () => {
    renderTree([col("c1", [req("r3"), req("r4")])]);
    fireEvent.dragStart(rowOf("r3"));
    dragOverAt(rowOf("r4"), 10);
    expect(rowOf("r4").getAttribute("data-drop")).toBe("before");
  });
});

describe("CollectionTree drag auto-expand", () => {
  function efolder(id: string, items: ItemIpc[], expanded: boolean): Extract<ItemIpc, { type: "folder" }> {
    return { type: "folder", id, name: id, items, expanded };
  }
  function ecol(id: string, items: ItemIpc[], expanded: boolean): CollectionIpc {
    return {
      id, name: id, items, variables: {}, auth: { kind: "none" }, default_tls: false,
      skip_tls_verify: false, pinned: false, description: null, created_at: 0, expanded,
    };
  }

  let rectSpy: ReturnType<typeof vi.spyOn>;
  beforeEach(() => {
    vi.useFakeTimers();
    rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockReturnValue({ top: 0, height: 100, bottom: 100, left: 0, right: 0, width: 0, x: 0, y: 0, toJSON: () => ({}) } as DOMRect);
  });
  afterEach(() => {
    rectSpy.mockRestore();
    vi.useRealTimers();
  });

  it("hovering a collapsed folder during drag for 700ms expands it (and persists)", () => {
    // c1 expanded so f1 row renders; f1 collapsed with child rIn; rDrag draggable at root.
    const onSetExpanded = vi.fn();
    setup({
      collections: [ecol("c1", [efolder("f1", [req("rIn")], false), req("rDrag")], true)],
      filterActive: false,
      onSetExpanded,
    });
    fireEvent.dragStart(rowOf("rDrag"));
    dragOverAt(rowOf("f1"), 50);
    act(() => vi.advanceTimersByTime(700));
    expect(screen.getByText("rIn")).toBeTruthy();
    expect(onSetExpanded).toHaveBeenCalledWith("c1", "f1", true);
  });

  it("leaving the target early cancels", () => {
    const onSetExpanded = vi.fn();
    setup({
      collections: [ecol("c1", [efolder("f1", [req("rIn")], false), req("rDrag")], true)],
      filterActive: false,
      onSetExpanded,
    });
    fireEvent.dragStart(rowOf("rDrag"));
    dragOverAt(rowOf("f1"), 50);
    act(() => vi.advanceTimersByTime(300));
    dragOverAt(rowOf("rDrag"), 50); // move to a different (sibling) row
    act(() => vi.advanceTimersByTime(400));
    expect(screen.queryByText("rIn")).toBeNull();
    expect(onSetExpanded).not.toHaveBeenCalledWith("c1", "f1", true);
  });

  it("dropping clears the pending timer", () => {
    const onSetExpanded = vi.fn();
    setup({
      collections: [ecol("c1", [efolder("f1", [req("rIn")], false), req("rDrag")], true)],
      filterActive: false,
      onSetExpanded,
    });
    fireEvent.dragStart(rowOf("rDrag"));
    dragOverAt(rowOf("f1"), 50);
    act(() => vi.advanceTimersByTime(300));
    dropAt(rowOf("f1"), 50);
    act(() => vi.advanceTimersByTime(700));
    expect(screen.queryByText("rIn")).toBeNull();
    expect(onSetExpanded).not.toHaveBeenCalledWith("c1", "f1", true);
  });

  it("dragEnd cancels the pending auto-expand timer", () => {
    const onSetExpanded = vi.fn();
    setup({
      collections: [ecol("c1", [efolder("f1", [req("rIn")], false), req("rDrag")], true)],
      filterActive: false,
      onSetExpanded,
    });
    fireEvent.dragStart(rowOf("rDrag"));
    dragOverAt(rowOf("f1"), 50);
    act(() => vi.advanceTimersByTime(300));
    fireEvent.dragEnd(rowOf("rDrag"));
    act(() => vi.advanceTimersByTime(400)); // 700ms total elapsed, but timer should be cleared
    expect(screen.queryByText("rIn")).toBeNull();
    expect(onSetExpanded).not.toHaveBeenCalledWith("c1", "f1", true);
  });
});

describe("CollectionTree persisted expansion", () => {
  function efolder(id: string, items: ItemIpc[], expanded: boolean): Extract<ItemIpc, { type: "folder" }> {
    return { type: "folder", id, name: id, items, expanded };
  }
  function ecol(id: string, items: ItemIpc[], expanded: boolean): CollectionIpc {
    return {
      id, name: id, items, variables: {}, auth: { kind: "none" }, default_tls: false,
      skip_tls_verify: false, pinned: false, description: null, created_at: 0, expanded,
    };
  }

  it("seeds open-state from persisted expanded flags", () => {
    setup({
      collections: [ecol("c1", [efolder("f1", [req("r1")], true)], true)],
      filterActive: false,
    });
    expect(screen.getByText("r1")).toBeTruthy();
  });

  it("toggling a folder persists via onSetExpanded(collectionId, folderId, newState)", () => {
    const onSetExpanded = vi.fn();
    setup({
      collections: [ecol("c1", [efolder("f1", [req("r1")], false)], true)],
      filterActive: false,
      onSetExpanded,
    });
    fireEvent.click(screen.getByLabelText("toggle-folder"));
    expect(onSetExpanded).toHaveBeenCalledWith("c1", "f1", true);
  });

  it("toggling a collection persists with null itemId", () => {
    const onSetExpanded = vi.fn();
    setup({
      collections: [col("c1", [req("r1")])],
      filterActive: false,
      onSetExpanded,
    });
    fireEvent.click(screen.getByLabelText("toggle-collection"));
    expect(onSetExpanded).toHaveBeenCalledWith("c1", null, true);
  });

  it("ArrowRight on a focused collection persists expand via onSetExpanded", () => {
    const onSetExpanded = vi.fn();
    setup({
      collections: [col("c1", [req("r1")])],
      filterActive: false,
      onSetExpanded,
    });
    const tree = screen.getByLabelText("collections-tree");
    fireEvent.keyDown(tree, { key: "ArrowDown" }); // focus c1
    fireEvent.keyDown(tree, { key: "ArrowRight" }); // expand c1
    expect(onSetExpanded).toHaveBeenCalledWith("c1", null, true);
  });

  it("ArrowLeft on a focused open collection persists collapse via onSetExpanded", () => {
    const onSetExpanded = vi.fn();
    setup({
      collections: [ecol("c1", [req("r1")], true)],
      filterActive: false,
      onSetExpanded,
    });
    const tree = screen.getByLabelText("collections-tree");
    fireEvent.keyDown(tree, { key: "ArrowDown" }); // focus c1
    fireEvent.keyDown(tree, { key: "ArrowLeft" }); // collapse c1
    expect(onSetExpanded).toHaveBeenCalledWith("c1", null, false);
  });

  it("ArrowRight on a focused folder persists expand via onSetExpanded", () => {
    const onSetExpanded = vi.fn();
    setup({
      collections: [ecol("c1", [efolder("f1", [req("r1")], false)], true)],
      filterActive: false,
      onSetExpanded,
    });
    const tree = screen.getByLabelText("collections-tree");
    fireEvent.keyDown(tree, { key: "ArrowDown" }); // focus c1
    fireEvent.keyDown(tree, { key: "ArrowDown" }); // focus f1 (c1 is expanded)
    fireEvent.keyDown(tree, { key: "ArrowRight" }); // expand f1
    expect(onSetExpanded).toHaveBeenCalledWith("c1", "f1", true);
  });
});

describe("CollectionTree reveals the active request", () => {
  // All three containers (collection c1 → folder f1 → request "deep") start collapsed,
  // so "deep" is hidden until the active-request reveal opens its ancestor path.
  const collapsedTree = () => [col("c1", [folder("f1", [req("deep")])])];

  it("opening a request expands its ancestor collection + folders to reveal it", () => {
    setup({ collections: collapsedTree(), filterActive: false, activeItemId: "deep" });
    expect(screen.getByText("deep")).toBeTruthy();
  });

  it("revealing is transient — it never persists expansion via onSetExpanded", () => {
    const onSetExpanded = vi.fn();
    setup({ collections: collapsedTree(), filterActive: false, activeItemId: "deep", onSetExpanded });
    expect(screen.getByText("deep")).toBeTruthy();
    expect(onSetExpanded).not.toHaveBeenCalled();
  });

  it("scrolls the revealed active row into view", () => {
    const scrolled: Element[] = [];
    const spy = vi
      .spyOn(Element.prototype, "scrollIntoView")
      .mockImplementation(function (this: Element) {
        scrolled.push(this);
      });
    try {
      setup({ collections: collapsedTree(), filterActive: false, activeItemId: "deep" });
      const row = document.querySelector('[data-node-id="deep"]');
      expect(row).toBeTruthy();
      expect(scrolled).toContain(row);
    } finally {
      spy.mockRestore();
    }
  });

  it("a later collections reload does not re-expand an ancestor the user collapsed", () => {
    // Reveal fires once per activeItemId, so a manual collapse must survive a reload
    // (e.g. an autosave round-trip that hands the tree a fresh-but-equal collections array).
    const props = () => makeProps({ collections: [col("c1", [req("deep")])], filterActive: false, activeItemId: "deep" });
    const { rerender } = renderWithSidebar(<CollectionTree {...props()} />);
    expect(screen.getByText("deep")).toBeTruthy(); // revealed on open

    fireEvent.click(screen.getByLabelText("toggle-collection")); // user collapses c1
    expect(screen.queryByText("deep")).toBeNull();

    rerender(
      <SidebarProvider>
        <CollectionTree {...props()} />
      </SidebarProvider>,
    );
    expect(screen.queryByText("deep")).toBeNull(); // stays collapsed — no re-reveal
  });
});

describe("CollectionTree reveals the open collection", () => {
  function spyScroll() {
    const scrolled: Element[] = [];
    const spy = vi.spyOn(Element.prototype, "scrollIntoView").mockImplementation(function (this: Element) {
      scrolled.push(this);
    });
    return { scrolled, restore: () => spy.mockRestore() };
  }

  it("opens direct children of the open collection, marks that row, and scrolls it", () => {
    const onSetExpanded = vi.fn();
    const scrolled: Element[] = [];
    let childPresentAtScroll = false;
    const spy = vi.spyOn(Element.prototype, "scrollIntoView").mockImplementation(function (this: Element) {
      scrolled.push(this);
      if (this.getAttribute("data-node-id") === "c1") {
        childPresentAtScroll = this.closest("li")?.querySelector("ul")?.textContent?.includes("r-direct") ?? false;
      }
    });
    try {
      setup({
        collections: [col("c1", [req("r-direct"), folder("f1", [req("r-nested")])])],
        activeCollectionId: "c1",
        onSetExpanded,
      });
      expect(screen.getByText("r-direct")).toBeTruthy();
      expect(screen.queryByText("r-nested")).toBeNull();
      const row = document.querySelector('[data-node-id="c1"]');
      expect(row?.getAttribute("data-active")).toBe("true");
      expect(childPresentAtScroll).toBe(true);
      expect(row?.className).toContain("before:bg-sidebar-accent");
      expect(row?.className).toContain("after:bg-primary");
      expect(scrolled).toContain(row);
      expect(onSetExpanded).not.toHaveBeenCalled();
    } finally {
      spy.mockRestore();
    }
  });

  it("scrolls the collection row when a request in another collection is also active", () => {
    const { scrolled, restore } = spyScroll();
    try {
      const other = { ...col("c-other", [req("r-other")]), expanded: true };
      setup({
        collections: [col("c1", [req("r-direct")]), other],
        activeCollectionId: "c1",
        activeItemId: "r-other",
      });
      const collectionRow = document.querySelector('[data-node-id="c1"]');
      const requestRow = document.querySelector('[data-node-id="r-other"]');
      expect(requestRow?.getAttribute("data-active")).toBe("true");
      expect(scrolled).toContain(collectionRow);
      expect(scrolled).not.toContain(requestRow);
    } finally {
      restore();
    }
  });

  it("a later collections reload does not re-expand a collection the user collapsed", () => {
    const props = () =>
      makeProps({
        collections: [col("c1", [req("r-direct")])],
        activeCollectionId: "c1",
      });
    const { rerender } = renderWithSidebar(<CollectionTree {...props()} />);
    expect(screen.getByText("r-direct")).toBeTruthy();

    fireEvent.click(screen.getByLabelText("toggle-collection"));
    expect(screen.queryByText("r-direct")).toBeNull();

    rerender(
      <SidebarProvider>
        <CollectionTree {...props()} />
      </SidebarProvider>,
    );
    expect(screen.queryByText("r-direct")).toBeNull();
  });

  it("keeps a seeded open collection open while revealing another on first mount", () => {
    const c1 = { ...col("c1", [req("r1")]), expanded: true };
    setup({
      collections: [c1, col("c2", [req("r2")])],
      activeCollectionId: "c2",
    });
    expect(screen.getByText("r1")).toBeTruthy();
    expect(screen.getByText("r2")).toBeTruthy();
  });

  it("reveals a collection that is missing on the first render and present on the second", () => {
    const onSetExpanded = vi.fn();
    const first = makeProps({
      collections: [col("c1", [req("r1")])],
      activeCollectionId: "c2",
      onSetExpanded,
    });
    const { rerender } = renderWithSidebar(<CollectionTree {...first} />);
    expect(screen.queryByText("r-child")).toBeNull();

    rerender(
      <SidebarProvider>
        <CollectionTree {...first} collections={[col("c1", [req("r1")]), col("c2", [req("r-child")])]} />
      </SidebarProvider>,
    );
    expect(screen.getByText("r-child")).toBeTruthy();
    expect(onSetExpanded).not.toHaveBeenCalled();
  });

  it("a name click marks and scrolls the collection the same way the palette does", () => {
    const { scrolled, restore } = spyScroll();
    function Harness() {
      const [activeCollectionId, setActiveCollectionId] = useState<string | null>(null);
      return (
        <CollectionTree
          {...makeProps({
            collections: [col("c1", [req("r1")]), col("c2", [req("r2")])],
            activeCollectionId,
            onOpenCollection: setActiveCollectionId,
          })}
        />
      );
    }
    try {
      renderWithSidebar(<Harness />);
      expect(screen.queryByText("r2")).toBeNull();
      const open = document.querySelector('[data-node-id="c2"] [aria-label="open-collection"]');
      fireEvent.click(open!);
      expect(screen.getByText("r2")).toBeTruthy();
      const row = document.querySelector('[data-node-id="c2"]');
      expect(row?.getAttribute("data-active")).toBe("true");
      expect(row?.className).toContain("before:bg-sidebar-accent");
      expect(row?.className).toContain("after:bg-primary");
      expect(scrolled).toContain(row);
    } finally {
      restore();
    }
  });
});

describe("CollectionTree expand/collapse all handle", () => {
  function efolder(id: string, items: ItemIpc[], expanded: boolean): Extract<ItemIpc, { type: "folder" }> {
    return { type: "folder", id, name: id, items, expanded };
  }

  it("expandAll() opens every collection and persists each with null itemId", () => {
    const props = makeProps({ collections: [col("c1", [req("r1")]), col("c2", [req("r2")])] });
    const ref = createRef<CollectionTreeHandle>();
    renderWithSidebar(<CollectionTree {...props} ref={ref} />);

    // Both collections start collapsed -> children hidden.
    expect(screen.queryByText("r1")).toBeNull();
    expect(screen.queryByText("r2")).toBeNull();

    act(() => ref.current!.expandAll());

    expect(screen.getByText("r1")).toBeTruthy();
    expect(screen.getByText("r2")).toBeTruthy();
    expect(props.onSetExpanded).toHaveBeenCalledWith("c1", null, true);
    expect(props.onSetExpanded).toHaveBeenCalledWith("c2", null, true);
  });

  it("collapseAll() closes every collection and persists each with null itemId", () => {
    // Both collections start expanded (children visible).
    const c1 = { ...col("c1", [req("r1")]), expanded: true };
    const c2 = { ...col("c2", [req("r2")]), expanded: true };
    const props = makeProps({ collections: [c1, c2] });
    const ref = createRef<CollectionTreeHandle>();
    renderWithSidebar(<CollectionTree {...props} ref={ref} />);

    expect(screen.getByText("r1")).toBeTruthy();

    act(() => ref.current!.collapseAll());

    expect(screen.queryByText("r1")).toBeNull();
    expect(screen.queryByText("r2")).toBeNull();
    expect(props.onSetExpanded).toHaveBeenCalledWith("c1", null, false);
    expect(props.onSetExpanded).toHaveBeenCalledWith("c2", null, false);
  });

  it("expandAll() targets collection ids only, never folder ids (top-level scope)", () => {
    // c1 holds a collapsed folder f1; expandAll must not persist f1.
    const props = makeProps({ collections: [{ ...col("c1", [efolder("f1", [req("rIn")], false)]), expanded: false }] });
    const ref = createRef<CollectionTreeHandle>();
    renderWithSidebar(<CollectionTree {...props} ref={ref} />);

    act(() => ref.current!.expandAll());

    expect(props.onSetExpanded).toHaveBeenCalledWith("c1", null, true);
    expect(props.onSetExpanded).not.toHaveBeenCalledWith("c1", "f1", true);
    // f1's own folded state is untouched: rIn stays hidden.
    expect(screen.queryByText("rIn")).toBeNull();
  });
});
