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

it("requires a dedicated approval for a native external diagnostic", async () => {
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
  expect(screen.getByText("Allow Noah to launch this diagnostic program on Windows?")).toBeTruthy();
  expect(screen.queryByText("Text supplied by the model")).toBeNull();
  expect(screen.queryByRole("button", { name: "Approve all" })).toBeNull();
  expect(invoke).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Go ahead" }));
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("approve_action", { approvalId: "external-diagnostic" }));
});

it("requires approval to save a documented profile draft", () => {
  useSessionStore.setState({
    autoConfirm: true,
    pendingApproval: {
      approval_id: "diagnostic-profile",
      tool_name: "external_tool_propose_profile",
      description: "",
      reason: "",
      parameters: { path: "Vendor/tool.exe", profile: { args: ["--report"] } },
    },
  });
  render(<ActionApproval />);
  expect(screen.getByText("Save this inactive diagnostic profile draft? Review it before activating it.")).toBeTruthy();
  expect(screen.getByText('["--report"]')).toBeTruthy();
  expect(invoke).not.toHaveBeenCalled();
});


it("does not auto-approve profile activation and shows its reviewed settings", async () => {
  useSessionStore.setState({
    autoConfirm: true,
    pendingApproval: {
      approval_id: "activate-diagnostic-profile",
      tool_name: "external_tool_activate_profile",
      description: "",
      reason: "",
      parameters: { path: "Vendor/tool.exe", profile: { args: ["--report"], approved_sha256: "abc", report: "sample.json" } },
    },
  });
  render(<ActionApproval />);
  expect(screen.getByText("SHA-256 abc")).toBeTruthy();
  expect(screen.getByText("Report file: sample.json")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Approve all" })).toBeNull();
  expect(invoke).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "Go ahead" }));
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("approve_action", { approvalId: "activate-diagnostic-profile" }));
});

it("requires a separate confirmation before changing the Print Spooler", () => {
  useSessionStore.setState({
    autoConfirm: true,
    pendingApproval: {
      approval_id: "restart-spooler",
      tool_name: "win_restart_spooler",
      description: "",
      reason: "",
      parameters: { operation: "restart", observed_state: "running" },
    },
  });
  render(<ActionApproval />);
  expect(screen.getByText("Action: restart the running service.")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Approve all" })).toBeNull();
  expect(invoke).not.toHaveBeenCalled();
});
