import { describe, it, expect, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import type { ImportSummaryIpc, PostmanImportIpc } from "@/ipc/client";
import { ImportSummaryDialog } from "./ImportSummaryDialog";

const summary: ImportSummaryIpc = {
  collections_total: 3,
  collections_existing: 1,
  environments_total: 2,
  environments_existing: 1,
  fingerprint: "preview",
  postman: [],
};

const collection: PostmanImportIpc = {
  kind: "collection",
  existing: true,
  skipped_everything: false,
  name: "Billing",
  requests: 3,
  grpc_requests: 1,
  review_requests: 2,
  variables: 1,
  skipped_method: 1,
  skipped_body: 2,
  skipped_auth: 3,
  skipped_invalid: 4,
  skipped_variables: 0,
  has_scripts: true,
};

describe("ImportSummaryDialog", () => {
  it("shows totals and how many will be updated, nothing deleted", () => {
    render(<ImportSummaryDialog open summary={summary} onConfirm={vi.fn()} onCancel={vi.fn()} />);
    expect(screen.getByText(/3 collections/i)).toBeInTheDocument();
    expect(screen.getByText(/2 environments/i)).toBeInTheDocument();
    expect(screen.getByText(/updated/i)).toBeInTheDocument();
    expect(screen.getByText(/items only on this machine are kept/i)).toBeInTheDocument();
    expect(screen.getByText(/nothing is deleted/i)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^import$/i })).toBeInTheDocument();
  });

  it("shows all sources, HTTP and gRPC counts, merge behavior and skipped content", () => {
    const env: PostmanImportIpc = {
      kind: "environment",
      existing: true,
      skipped_everything: false,
      name: "Staging",
      requests: 0,
      grpc_requests: 0,
      review_requests: 0,
      variables: 3,
      skipped_method: 0,
      skipped_body: 0,
      skipped_auth: 0,
      skipped_invalid: 0,
      skipped_variables: 1,
      has_scripts: false,
    };
    render(
      <ImportSummaryDialog
        open
        summary={{
          ...summary,
          collections_total: 1,
          postman: [
            collection,
            env,
            { ...env, kind: "globals", name: "Shared", existing: false, skipped_variables: 0 },
          ],
        }}
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
      />,
    );
    expect(screen.getByRole("alertdialog", { name: /postman/i })).toBeVisible();
    expect(screen.getByText("1 collection · 2 environments")).toBeVisible();
    expect(screen.getByText("2 HTTP · 1 gRPC · 7 variables")).toBeVisible();
    expect(screen.getByText("2 requests need review")).toBeVisible();
    expect(screen.getByText(/2 requests need review\. Check for omitted uploads, NTLM credentials or missing URLs/)).toBeVisible();
    expect(screen.getByText("10 requests and 1 variable skipped")).toBeVisible();
    expect(screen.getByText("Billing")).toBeVisible();
    expect(screen.getByText("Staging")).toBeVisible();
    expect(screen.getByText("Shared")).toBeVisible();
    expect(screen.getByText("Collection · Update")).toBeVisible();
    expect(screen.getByText("Environment · Update")).toBeVisible();
    expect(screen.getByText("Globals")).toBeVisible();
    expect(screen.getByText(/unsupported method \(1\)/i)).toHaveTextContent(
      /unsupported body \(2\).*unsupported authorization \(3\).*invalid request \(4\)/i,
    );
    expect(screen.getByText(/variable \(1\)/i)).toBeVisible();
    expect(screen.getByText(/2 items already exist/i)).toBeVisible();
    expect(screen.getByText(/globals become a regular environment/i)).toBeVisible();
    expect(screen.getByText(/scripts.*never run/i)).toBeVisible();
    expect(screen.getByText(/plain text/i)).toBeVisible();
    expect(screen.getByRole("button", { name: /^import$/i })).toBeEnabled();
  });

  it("shows why no entries can be imported and blocks confirmation", () => {
    const onConfirm = vi.fn();
    render(
      <ImportSummaryDialog
        open
        summary={{
          ...summary,
          collections_total: 0,
          collections_existing: 0,
          environments_total: 0,
          environments_existing: 0,
          postman: [{
            ...collection,
            existing: false,
            skipped_everything: true,
            requests: 0,
            grpc_requests: 0,
            review_requests: 0,
            variables: 0,
          }],
        }}
        onConfirm={onConfirm}
        onCancel={vi.fn()}
      />,
    );
    expect(screen.getByText(/no supported requests/i)).toBeVisible();
    expect(screen.getByText("Collection · Skipped")).toBeVisible();
    expect(screen.getByText(/unsupported authorization/i)).toBeVisible();
    const action = screen.getByRole("button", { name: /^import$/i });
    expect(action).toBeDisabled();
    action.click();
    expect(onConfirm).not.toHaveBeenCalled();
  });

  it("uses the importer's skip decision even without a known reason to display", () => {
    const skippedGlobals: PostmanImportIpc = {
      kind: "globals",
      name: "Shared",
      existing: false,
      skipped_everything: true,
      requests: 0,
      grpc_requests: 0,
      review_requests: 0,
      variables: 0,
      skipped_variables: 0,
      skipped_method: 0,
      skipped_body: 0,
      skipped_auth: 0,
      skipped_invalid: 0,
      has_scripts: false,
    };
    render(
      <ImportSummaryDialog
        open
        summary={{
          ...summary,
          collections_total: 1,
          environments_total: 0,
          environments_existing: 0,
          postman: [collection, skippedGlobals],
        }}
        onConfirm={vi.fn()}
        onCancel={vi.fn()}
      />,
    );
    expect(screen.getByText("Globals · Skipped")).toBeVisible();
    expect(screen.queryByText(/globals become a regular environment/i)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^import$/i })).toBeEnabled();
  });

  it("fires onConfirm when Import is clicked", async () => {
    const onConfirm = vi.fn();
    render(<ImportSummaryDialog open summary={summary} onConfirm={onConfirm} onCancel={vi.fn()} />);
    screen.getByRole("button", { name: /^import$/i }).click();
    expect(onConfirm).toHaveBeenCalled();
  });
});
