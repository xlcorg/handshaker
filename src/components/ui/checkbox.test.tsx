import { describe, expect, it } from "vitest";
import { render, screen } from "@testing-library/react";
import { Checkbox } from "./checkbox";

describe("Checkbox", () => {
  it("exposes the indeterminate state", () => {
    render(<Checkbox checked="indeterminate" aria-label="collection" />);
    const box = screen.getByRole("checkbox", { name: "collection" });
    expect(box).toHaveAttribute("data-state", "indeterminate");
    expect(box).toHaveAttribute("aria-checked", "mixed");
  });
});
