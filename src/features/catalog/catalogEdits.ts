import { useSyncExternalStore } from "react";
import type {
  CollectionEditIpc,
  CollectionIpc,
  IpcError,
} from "@/ipc/bindings";
import { ipc } from "@/ipc/client";
import { messages } from "@/lib/messages";
import { replaceItemInTree } from "./treeEdit";
import { findItemById, findSavedRequest } from "./treeNav";

const m = messages.catalog.edits;

const AUTOSAVE_DELAY_MS = 500;
const REPLY_TIMEOUT_MS = 30_000;

export type EditField = CollectionEditIpc["field"];
export type EditValue = CollectionEditIpc["next"];
export type SaveStatus =
  | "saving"
  | "saved"
  | "incomplete"
  | "failed"
  | "conflict";

export interface EditTarget {
  collectionId: string;
  field: EditField;
  /** Set for `request` only. */
  requestId?: string;
  /** The renamed folder or request. Set for `name` only, which else is the collection's. */
  itemId?: string;
}

export interface CatalogNotice {
  key: string;
  text: string;
  /** False when only a restart helps. */
  reload: boolean;
}

interface Change {
  next: EditValue;
  explicitDelete: boolean;
}

/** One editor of one target. It outlives the editor only while a save is unfinished. */
interface Session {
  target: EditTarget;
  /** The confirmed value the pending input started from. */
  original: EditValue;
  latest: EditValue;
  pending: Change[];
  sending: Change | null;
  scheduled: boolean;
  timer: ReturnType<typeof setTimeout> | null;
  done: { promise: Promise<boolean>; resolve: (ok: boolean) => void } | null;
  open: boolean;
  edited: boolean;
  /** Some input is left out of `latest`, such as a variable without a name. */
  incomplete: boolean;
  stopped: "failed" | "conflict" | null;
  /** Changes when the editor has to show `latest` again. */
  seed: number;
}

type Problem =
  | "failed"
  | "unconfirmed"
  | "conflict"
  | "configuration"
  | "recovery";

interface Host {
  tree: () => CollectionIpc[];
  apply: (tree: CollectionIpc[]) => void;
  refresh: () => Promise<boolean>;
}

class NoReply extends Error {}

export function editKey(t: EditTarget): string {
  return [t.collectionId, t.field, t.requestId ?? t.itemId].filter(Boolean).join("/");
}

/** Undefined when the target is missing. */
export function readTarget(
  tree: readonly CollectionIpc[],
  t: EditTarget,
): EditValue | undefined {
  if (t.field === "request")
    return findSavedRequest(tree, t.collectionId, t.requestId ?? "")?.template;
  const c = tree.find((root) => root.id === t.collectionId);
  if (!c) return undefined;
  if (t.field === "tls")
    return { default_tls: c.default_tls, skip_tls_verify: c.skip_tls_verify };
  if (t.field === "links") return c.links ?? [];
  return c[t.field];
}

function writeTarget(
  tree: CollectionIpc[],
  t: EditTarget,
  value: EditValue,
): CollectionIpc[] {
  const edit = { field: t.field, next: value } as CollectionEditIpc;
  if (edit.field === "request")
    return replaceItemInTree(
      tree,
      t.collectionId,
      t.requestId ?? "",
      edit.next,
    );
  const patch = edit.field === "tls" ? edit.next : { [edit.field]: edit.next };
  return tree.map((c) => (c.id === t.collectionId ? { ...c, ...patch } : c));
}

export function deepEqual(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object" || !a || !b)
    return (a ?? null) === (b ?? null);
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  const left = a as Record<string, unknown>;
  const right = b as Record<string, unknown>;
  return [...new Set([...Object.keys(a), ...Object.keys(b)])].every((k) =>
    deepEqual(left[k], right[k]),
  );
}

/** Reject after 30 seconds. Rust keeps working, and its late reply is ignored. */
export function withReply<T>(reply: Promise<T>): Promise<T> {
  let timer: ReturnType<typeof setTimeout>;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new NoReply()), REPLY_TIMEOUT_MS);
  });
  return Promise.race([reply, timeout]).finally(() => clearTimeout(timer));
}

function problemOf(error: unknown): Problem {
  if (error instanceof Error) return "unconfirmed";
  switch ((error as IpcError | null)?.type) {
    case "RecoveryRequired":
      return "recovery";
    case "CatalogConflict":
      return "conflict";
    case "ConfigCorrupt":
      return "configuration";
    default:
      return "failed";
  }
}

const disconnected: Host = {
  tree: () => [],
  apply: () => {},
  refresh: async () => false,
};
let host = disconnected;
let sessions = new Map<string, Session>();
let notices: readonly CatalogNotice[] = [];
let recovery = false;
let tail: Promise<unknown> = Promise.resolve();
let version = 0;
let snapshots = 0;
const listeners = new Set<() => void>();

function emit() {
  version += 1;
  for (const listener of listeners) listener();
}

/** Saves and refreshes take turns, so a snapshot never overlaps an unsettled save. */
function exclusive<T>(work: () => Promise<T>): Promise<T> {
  const run = tail.then(work);
  tail = run.catch(() => {});
  return run;
}

function notify(key: string, text: string, reload: boolean) {
  notices = [...notices.filter((n) => n.key !== key), { key, text, reload }];
}

function labelOf(t: EditTarget): string {
  const tree = host.tree();
  const collection = tree.find((c) => c.id === t.collectionId);
  const itemId = t.requestId ?? t.itemId;
  const item = itemId && findItemById(collection?.items ?? [], itemId);
  return m.target(
    item ? item.name : m.fields[t.field],
    collection?.name ?? m.unknownCollection,
  );
}

const settled = (s: Session) => !s.sending && s.pending.length === 0;

function clearTimer(s: Session) {
  if (s.timer) clearTimeout(s.timer);
  s.timer = null;
}

/** Report the outcome once nothing is left to send. A closed editor leaves no draft behind. */
function finish(s: Session) {
  s.done?.resolve(!s.stopped && !s.incomplete);
  s.done = null;
  const key = editKey(s.target);
  if (!s.open && sessions.get(key) === s) sessions.delete(key);
}

function stop(s: Session, problem: Problem) {
  s.stopped = problem === "conflict" ? "conflict" : "failed";
  s.pending = [];
  clearTimer(s);
  if (problem === "recovery") pauseForRecovery();
  else notify(editKey(s.target), m[problem](labelOf(s.target)), true);
  finish(s);
}

function pauseForRecovery() {
  notify("recovery", m.recovery, false);
  if (recovery) return;
  recovery = true;
  for (const s of [...sessions.values()])
    if (s.pending.length) stop(s, "recovery");
}

function schedule(s: Session) {
  clearTimer(s);
  if (s.scheduled || !s.pending.length) return;
  s.scheduled = true;
  void exclusive(() => send(s));
}

async function send(s: Session) {
  s.scheduled = false;
  const change = s.pending.shift();
  if (!change) return;
  s.sending = change;
  emit();
  const { collectionId, field, requestId } = s.target;
  const edit = {
    field,
    item_id: requestId,
    base: s.original,
    next: change.next,
  } as CollectionEditIpc;
  try {
    await withReply(
      ipc.collectionEdit(collectionId, edit, change.explicitDelete),
    );
  } catch (error) {
    s.sending = null;
    stop(s, problemOf(error));
    emit();
    if (!recovery) void host.refresh();
    return;
  }
  s.sending = null;
  s.original = change.next;
  host.apply(writeTarget(host.tree(), s.target, change.next));
  if (!s.pending.length) finish(s);
  else if (!s.timer) schedule(s);
  emit();
}

function flushSession(s: Session): Promise<boolean> {
  if (s.stopped || settled(s))
    return Promise.resolve(!s.stopped && !s.incomplete);
  if (!s.done) {
    let resolve!: (ok: boolean) => void;
    const promise = new Promise<boolean>((r) => (resolve = r));
    s.done = { promise, resolve };
  }
  schedule(s);
  return s.done.promise;
}

/** Ordinary catalog edits. The queue lives above the editors, so a save can finish and
 *  report a problem after its editor closed. */
export const catalogEdits = {
  connect(next: Host) {
    host = next;
  },
  reset() {
    for (const s of sessions.values()) clearTimer(s);
    host = disconnected;
    sessions = new Map();
    notices = [];
    recovery = false;
    tail = Promise.resolve();
    emit();
  },
  subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
  version: () => version,
  /** Counts authoritative trees only. Local tree actions can still roll back. */
  snapshots: () => snapshots,
  tree: () => host.tree(),
  notices: () => notices,
  exclusive,
  refresh: () => host.refresh(),

  /** Start editing from `original`. Reopening a target that is still saving continues it. */
  open(target: EditTarget, original: EditValue) {
    const key = editKey(target);
    const current = sessions.get(key);
    if (current) {
      current.open = true;
      return;
    }
    sessions.set(key, {
      target,
      original,
      latest: original,
      pending: [],
      sending: null,
      scheduled: false,
      timer: null,
      done: null,
      open: true,
      edited: false,
      incomplete: false,
      stopped: null,
      seed: 0,
    });
    emit();
  },

  /** Hand off the latest change without waiting for it. */
  close(key: string) {
    const s = sessions.get(key);
    if (!s) return;
    s.open = false;
    void flushSession(s);
    if (settled(s)) finish(s);
    emit();
  },

  /** What an editor opened now has to show: the unfinished save, else the saved value. */
  current(target: EditTarget): EditValue | undefined {
    const s = sessions.get(editKey(target));
    return s && !s.stopped ? s.latest : readTarget(host.tree(), target);
  },

  /** The latest value that newer input cannot replace: a waiting explicit delete, else the
   *  value being sent, else the confirmed one. */
  sent(key: string): EditValue | undefined {
    const s = sessions.get(key);
    const waiting = s?.pending.filter((change) => change.explicitDelete).at(-1);
    return (waiting ?? s?.sending)?.next ?? s?.original;
  },

  session: (key: string): Readonly<Session> | undefined => sessions.get(key),

  status(key: string): SaveStatus {
    const s = sessions.get(key);
    if (!s) return "saved";
    return (
      s.stopped ??
      (!settled(s) ? "saving" : s.incomplete ? "incomplete" : "saved")
    );
  },

  /** Record input. `now` skips the typing delay. An explicit delete is always sent on
   *  its own, and a stopped session keeps the input without saving it. Input that waited
   *  for the user to confirm it passes the `base` it started from, which must still hold. */
  edit(
    key: string,
    next: EditValue,
    options: {
      now?: boolean;
      explicitDelete?: boolean;
      incomplete?: boolean;
      base?: EditValue;
    } = {},
  ) {
    const s = sessions.get(key);
    if (!s) return;
    const explicitDelete = options.explicitDelete ?? false;
    if (
      !s.stopped &&
      options.base !== undefined &&
      !deepEqual(options.base, s.latest)
    )
      stop(s, "conflict");
    s.latest = next;
    s.edited = true;
    s.incomplete = options.incomplete ?? false;
    if (!s.stopped) {
      const last = s.pending.at(-1);
      if (last && !last.explicitDelete && !explicitDelete) s.pending.pop();
      const prior = s.pending.at(-1) ?? s.sending ?? { next: s.original };
      if (!deepEqual(next, prior.next))
        s.pending.push({ next, explicitDelete });
      if (!s.pending.length) {
        clearTimer(s);
        if (!s.sending) finish(s);
      } else if (recovery) {
        stop(s, "recovery");
      } else if (options.now || explicitDelete) {
        schedule(s);
      } else {
        clearTimer(s);
        s.timer = setTimeout(() => schedule(s), AUTOSAVE_DELAY_MS);
      }
    }
    emit();
  },

  /** Send the pending changes of one editor, or of all, without the typing delay. Resolves
   *  to true only after their latest input was confirmed. */
  async flush(key?: string): Promise<boolean> {
    const targets = [...sessions.entries()].filter(
      ([k]) => key === undefined || k === key,
    );
    const results = await Promise.all(targets.map(([, s]) => flushSession(s)));
    return results.every(Boolean);
  },

  /** Publish an authoritative tree. Untouched editors follow it. Another writer's change
   *  to an edited target stops that autosave. */
  replaceTree(next: CollectionIpc[]) {
    for (const s of [...sessions.values()]) {
      const live = readTarget(next, s.target);
      if (s.stopped || (live !== undefined && deepEqual(live, s.original)))
        continue;
      if (!settled(s) || s.incomplete) stop(s, "conflict");
      else if (live !== undefined) {
        s.original = s.latest = live;
        s.seed += 1;
      }
    }
    host.apply(next);
    snapshots += 1;
    emit();
  },

  /** Load the saved values, then drop the input of the stopped editors among `keys`. */
  async reload(keys: readonly string[]): Promise<boolean> {
    if (!(await host.refresh())) return false;
    for (const key of keys) {
      catalogEdits.dismiss(key);
      const s = sessions.get(key);
      const live = s && readTarget(host.tree(), s.target);
      if (!s?.stopped || live === undefined) continue;
      s.original = s.latest = live;
      s.stopped = null;
      s.incomplete = false;
      s.edited = false;
      s.seed += 1;
    }
    emit();
    return true;
  },

  dismiss(key: string) {
    notices = notices.filter((n) => n.key !== key);
    emit();
  },

  refreshFailed() {
    notify("refresh", m.refreshFailed, true);
    emit();
  },

  /** True when a notice explains what blocks catalog writes and replaces the caller's
   *  own message. A pending commit pauses every write until a restart. A conflict needs
   *  the `target` that has to be reloaded. */
  handleBlocked(error: unknown, target?: EditTarget): boolean {
    const problem = problemOf(error);
    if (problem === "recovery") pauseForRecovery();
    else if (problem === "configuration")
      notify("settings", m.settingsUnreadable, false);
    else if (problem === "conflict" && target)
      notify(editKey(target), m.conflict(labelOf(target)), true);
    else return false;
    emit();
    return true;
  },
};

/** Re-render on every change of the edit sessions and notices. */
export function useCatalogEdits(): typeof catalogEdits {
  useSyncExternalStore(catalogEdits.subscribe, catalogEdits.version);
  return catalogEdits;
}
