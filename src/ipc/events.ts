import { events } from "./bindings";
import type {
  AgentPresenceChanged,
  CatalogChanged,
  ContractUpdated,
  HistoryChanged,
  HistoryRecordFailed,
} from "./bindings";

/**
 * Exported as the IPC event surface for sub-project #3 (contract-change notifications).
 * Not subscribed to in sub-project #2 — the lazy model re-describes on demand / via the
 * manual Refresh button, so no push subscription is needed yet. Do not remove.
 *
 * Subscribe to backend events. Returns an unlisten function.
 */
export function onContractUpdated(
  handler: (e: ContractUpdated) => void,
): Promise<() => void> {
  return events.contractUpdated.listen((evt) => handler(evt.payload));
}

export function onAgentPresenceChanged(
  handler: (e: AgentPresenceChanged) => void,
): Promise<() => void> {
  return events.agentPresenceChanged.listen((evt) => handler(evt.payload));
}

export function onHistoryChanged(
  handler: (e: HistoryChanged) => void,
): Promise<() => void> {
  return events.historyChanged.listen((evt) => handler(evt.payload));
}

export function onHistoryRecordFailed(
  handler: (e: HistoryRecordFailed) => void,
): Promise<() => void> {
  return events.historyRecordFailed.listen((evt) => handler(evt.payload));
}

export function onCatalogChanged(handler: (event: CatalogChanged) => void): Promise<() => void> {
  return events.catalogChanged.listen(evt => handler(evt.payload));
}
