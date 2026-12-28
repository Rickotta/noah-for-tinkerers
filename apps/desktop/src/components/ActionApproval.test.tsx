// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { useSessionStore } from "../stores/sessionStore";
import { ActionApproval } from "./ActionApproval";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn().mockResolvedValue(undefined) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(() => {}) }));

afterEach(() => {
  cleanup();
  invoke.mockClear();
  useSessionStore.setState({ autoConfirm: false, pendingApproval: null });
});

it("requires a dedicated approval for a confined external diagnostic", async () => {
  useSessionStore.setState({
    autoConfirm: true,
    pendingApproval: {
      approval_id: "external-diagnostic",
      tool_name: "external_tool_run",
      description: "CPU-Z",
      reason: "Text supplied by the model",
      parameters: { name: "cpu-z", operation: "cpu_summary" },
    },
  });
  render(<ActionApproval />);
  expect(screen.getByText("Run CPU-Z in isolation to read the core and thread counts?")).toBeTruthy();
  expect(screen.queryByText("Text supplied by the model")).toBeNull();
  expect(screen.queryByRole("button", { name: "Approve all" })).toBeNull();
  expect(invoke).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Go ahead" }));
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("approve_action", { approvalId: "external-diagnostic" }));
});
