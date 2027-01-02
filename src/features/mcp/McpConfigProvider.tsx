import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import type {
  IpcError,
  McpBinaryPathIpc,
  McpConfigIpc,
  McpEnvironmentIpc,
} from "@/ipc/bindings";
import { mcpBinaryPath, mcpConfigGet, mcpConfigSet } from "@/ipc/client";
import { messages } from "@/lib/messages";

export interface McpConfigContextValue {
  config: McpConfigIpc | null;
  environments: McpEnvironmentIpc[];
  binaryPath: McpBinaryPathIpc | null;
  loading: boolean;
  saving: boolean;
  error: string | null;
  isRequestAllowed: (id: string) => boolean;
  toggleRequestAllowed: (id: string) => Promise<void>;
  updateConfig: (patch: Partial<McpConfigIpc>) => Promise<void>;
  reload: () => Promise<void>;
  openMcpSettings: () => void;
  /** WorkflowApp registers the handler that opens Settings on the MCP section. */
  registerOpenSettings: (open: () => void) => void;
}

const McpConfigContext = createContext<McpConfigContextValue | null>(null);

/** Only a restart clears a pending commit. An unreadable file needs the user's attention. */
function describe(error: unknown, fallback: string): string {
  switch ((error as IpcError | null)?.type) {
    case "RecoveryRequired":
      return messages.settings.mcp.recovery;
    case "ConfigCorrupt":
      return messages.settings.mcp.unreadable;
    default:
      return fallback;
  }
}

export function McpConfigProvider({
  children,
  onOpenSettings,
}: {
  children: ReactNode;
  onOpenSettings?: () => void;
}) {
  const [config, setConfig] = useState<McpConfigIpc | null>(null);
  const [environments, setEnvironments] = useState<McpEnvironmentIpc[]>([]);
  const [binaryPath, setBinaryPath] = useState<McpBinaryPathIpc | null>(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const configRef = useRef<McpConfigIpc | null>(null);
  const chain = useRef<Promise<void>>(Promise.resolve());
  const saves = useRef(0);
  // Bumps on each local edit so a reload queued earlier cannot overwrite it.
  const revision = useRef(0);
  const openSettingsRef = useRef(onOpenSettings);
  if (onOpenSettings) openSettingsRef.current = onOpenSettings;

  const enqueue = useCallback((job: () => Promise<void>) => {
    const run = chain.current.then(job, job);
    chain.current = run.then(
      () => undefined,
      () => undefined,
    );
    return run;
  }, []);

  const reload = useCallback(() => {
    const seq = revision.current;
    return enqueue(async () => {
      if (revision.current !== seq) return;
      try {
        const [state, binary] = await Promise.all([
          mcpConfigGet(),
          mcpBinaryPath(),
        ]);
        if (revision.current !== seq) return;
        configRef.current = state.config;
        setConfig(state.config);
        setEnvironments(state.environments);
        setBinaryPath(binary);
        setError(null);
      } catch (error) {
        if (revision.current === seq)
          setError(describe(error, messages.settings.mcp.loadFailed));
      } finally {
        if (revision.current === seq) setLoading(false);
      }
    });
  }, [enqueue]);

  useEffect(() => {
    void reload();
  }, [reload]);

  const updateConfig = useCallback(
    (patch: Partial<McpConfigIpc>) => {
      const base = configRef.current;
      if (!base) return Promise.resolve();
      revision.current += 1;
      const seq = revision.current;
      const next: McpConfigIpc = { ...base, ...patch };
      configRef.current = next;
      setConfig(next);
      setError(null);
      return enqueue(async () => {
        saves.current += 1;
        setSaving(true);
        try {
          const saved = await mcpConfigSet(next);
          if (revision.current === seq) {
            configRef.current = saved;
            setConfig(saved);
          }
        } catch (error) {
          if (revision.current === seq) {
            setError(describe(error, messages.settings.mcp.saveFailed));
            try {
              const state = await mcpConfigGet();
              if (revision.current === seq) {
                configRef.current = state.config;
                setConfig(state.config);
                setEnvironments(state.environments);
              }
            } catch (error) {
              setError(describe(error, messages.settings.mcp.loadFailed));
            }
          }
        } finally {
          saves.current = Math.max(0, saves.current - 1);
          setSaving(saves.current > 0);
        }
      });
    },
    [enqueue],
  );

  const toggleRequestAllowed = useCallback(
    (id: string) => {
      const base = configRef.current;
      if (!base) return Promise.resolve();
      const has = base.allowed_request_ids.includes(id);
      const allowed_request_ids = has
        ? base.allowed_request_ids.filter((item) => item !== id)
        : [...base.allowed_request_ids, id];
      return updateConfig({ allowed_request_ids });
    },
    [updateConfig],
  );

  const isRequestAllowed = useCallback(
    (id: string) => config?.allowed_request_ids.includes(id) ?? false,
    [config],
  );

  const openMcpSettings = useCallback(() => {
    openSettingsRef.current?.();
  }, []);

  const registerOpenSettings = useCallback((open: () => void) => {
    openSettingsRef.current = open;
  }, []);

  const value = useMemo<McpConfigContextValue>(
    () => ({
      config,
      environments,
      binaryPath,
      loading,
      saving,
      error,
      isRequestAllowed,
      toggleRequestAllowed,
      updateConfig,
      reload,
      openMcpSettings,
      registerOpenSettings,
    }),
    [
      config,
      environments,
      binaryPath,
      loading,
      saving,
      error,
      isRequestAllowed,
      toggleRequestAllowed,
      updateConfig,
      reload,
      openMcpSettings,
      registerOpenSettings,
    ],
  );

  return (
    <McpConfigContext.Provider value={value}>
      {children}
    </McpConfigContext.Provider>
  );
}

export function useMcpConfig(): McpConfigContextValue {
  const ctx = useContext(McpConfigContext);
  if (!ctx)
    throw new Error("useMcpConfig must be used within <McpConfigProvider>");
  return ctx;
}

/** Sidebar rows render outside tests' providers. Missing context means "not allowed". */
export function useMcpConfigOptional(): McpConfigContextValue | null {
  return useContext(McpConfigContext);
}
