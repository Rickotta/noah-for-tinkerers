// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { ApiKeyOnboarding } from "./ApiKeyOnboarding";
import { PortableTools } from "./PortableTools";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
afterEach(() => {
  cleanup();
  invoke.mockReset();
});

it("accepts the selected portable provider's key through the password field", async () => {
  const complete = vi.fn();
  invoke.mockImplementation(async (command: string) => {
    if (command === "get_llm_provider") return "openai";
    if (command === "set_llm_provider") return false;
    return undefined;
  });
  render(<ApiKeyOnboarding portable onComplete={complete} />);
  const provider = await screen.findByLabelText("AI provider");
  fireEvent.change(provider, { target: { value: "mistral" } });
  await waitFor(() => expect(provider).toHaveProperty("value", "mistral"));
  const key = screen.getByLabelText("API Key");
  expect(key).toHaveProperty("type", "password");
  fireEvent.change(key, { target: { value: "synthetic-mistral-key" } });
  fireEvent.click(screen.getByRole("button", { name: "Use key for this launch" }));
  await waitFor(() => expect(complete).toHaveBeenCalledOnce());
  expect(invoke).toHaveBeenCalledWith("set_api_key", { apiKey: "synthetic-mistral-key" });
  expect(key).toHaveProperty("value", "");
  expect(JSON.stringify(localStorage)).not.toContain("synthetic-mistral-key");
});

it("requires a review click before recording executable identity", async () => {
  const sha256 = "a".repeat(64);
  invoke.mockImplementation(async (command: string) => {
    if (command === "portable_info") return { cases: [], reports: "D:/Intervention/Reports" };
    if (command === "portable_catalog") return {
      tools: [{ path: "Smartmontools/smartctl.exe", name: "smartctl.exe",
        adapter: "smartmontools", version: null, sha256, status: "recognised" }],
      adapters: [],
    };
    return undefined;
  });
  render(<PortableTools onClose={() => {}} />);
  const review = await screen.findByRole("button", { name: "Review file identity" });
  expect(invoke).not.toHaveBeenCalledWith("portable_approve_identity", expect.anything());
  fireEvent.click(review);
  fireEvent.click(screen.getByRole("button", { name: "Record this hash" }));
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("portable_approve_identity", {
    path: "Smartmontools/smartctl.exe", sha256, version: "",
  }));
});

it("imports an archive only after confirmation and previews documentation as text", async () => {
  const sha256 = "b".repeat(64);
  invoke.mockImplementation(async (command: string) => {
    if (command === "portable_info") return { cases: [], reports: "D:/Intervention/Reports" };
    if (command === "portable_catalog") return {
      tools: [
        { path: "tool.zip", name: "tool.zip", adapter: null, version: null, sha256, status: "archive_only" },
        { path: "README.md", name: "README.md", adapter: null, version: null, sha256: null, status: "documentation" },
      ],
      adapters: [],
    };
    if (command === "portable_preview_document") return "<script>Synthetic documentation</script>";
    return undefined;
  });
  const { container } = render(<PortableTools onClose={() => {}} />);
  fireEvent.click(await screen.findByRole("button", { name: "Import ZIP" }));
  expect(invoke).not.toHaveBeenCalledWith("portable_import_archive", expect.anything());
  fireEvent.click(screen.getByRole("button", { name: "Extract files" }));
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("portable_import_archive", { path: "tool.zip", sha256 }));
  const preview = await screen.findByRole("button", { name: "Read local text" });
  await waitFor(() => expect(preview).toHaveProperty("disabled", false));
  fireEvent.click(preview);
  await screen.findByText("<script>Synthetic documentation</script>");
  expect(container.querySelector("script")).toBeNull();
});
