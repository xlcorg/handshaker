import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "@fontsource/inter/200.css";
import "@fontsource/inter/400.css";
import "@fontsource/inter/500.css";
import "@fontsource/inter/600.css";
import "@fontsource/inter/700.css";
import "@fontsource/jetbrains-mono/400.css";
import "@fontsource/jetbrains-mono/500.css";
import "@fontsource/jetbrains-mono/600.css";
import "@/styles/globals.css";
import { WorkflowApp } from "@/app/WorkflowApp";
import { CatalogProvider } from "@/features/catalog/CatalogProvider";
import { McpConfigProvider } from "@/features/mcp/McpConfigProvider";
import { TooltipProvider } from "@/components/ui/tooltip";
// Side-effect import: kicks off Monaco chunk download in parallel with React
// boot, so by the time the user picks a method the editor mounts instantly
// instead of flashing a Suspense fallback.
import "@/lib/monaco";

document.documentElement.classList.add("dark");

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <TooltipProvider delayDuration={150} skipDelayDuration={400}>
      <CatalogProvider>
        <McpConfigProvider>
          <WorkflowApp />
        </McpConfigProvider>
      </CatalogProvider>
    </TooltipProvider>
  </StrictMode>
);
