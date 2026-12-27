// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { SettingsPanel } from "./SettingsPanel";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("../hooks/useTheme", () => ({
  useTheme: () => ({ preference: "auto", setTheme: vi.fn() }),
}));

afterEach(cleanup);

it("uses the provider catalog and saves Mistral model and reasoning preferences", async () => {
  invoke.mockImplementation(async (command: string, args?: { provider: string }) => {
    switch (command) {
      case "get_build_commit": return "daa6132c17e10000000000000000000000000000";
      case "get_llm_provider": return "openai";
      case "set_llm_provider":
      case "has_api_key": return true;
      case "get_llm_model": return args?.provider === "mistral" ? {
        model: null, reasoning: false, default_model: "mistral-5-nano",
        options: [
          { id: "mistral-5-nano", label: "Mistral 5 Nano", reasoning: true },
          { id: "mistral-5-flash", label: "Mistral 5 Flash", reasoning: true },
          { id: "compatible-model", label: "Model from the local catalog", reasoning: false },
        ],
      } : {
        model: null, reasoning: false, default_model: "gpt-5.4",
        options: [{ id: "gpt-5.4", label: "GPT-5.4", reasoning: false }],
      };
      default: return undefined;
    }
  });

  render(<SettingsPanel />);
  await screen.findByRole("option", { name: "GPT-5.4" }, { timeout: 3000 });
  fireEvent.change(screen.getByLabelText("AI provider"), { target: { value: "mistral" } });
  await screen.findByRole("option", { name: "Mistral 5 Flash" });
  expect(screen.getByRole("option", { name: "Mistral 5 Nano" })).toBeTruthy();
  expect(screen.getByText(/Set MISTRAL_API_KEY/)).toBeTruthy();
  expect(screen.getByText("Active model mistral-5-nano")).toBeTruthy();
  expect(screen.getByText("Build commit daa6132c17e10000000000000000000000000000")).toBeTruthy();

  const model = screen.getByLabelText("Conversation model");
  expect(model).toHaveProperty("value", "");
  expect(screen.getByRole("option", { name: /default model.*mistral-5-nano/i })).toBeTruthy();
  fireEvent.change(model, { target: { value: "mistral-5-flash" } });
  await waitFor(() => expect(model).toHaveProperty("value", "mistral-5-flash"));
  expect(screen.getByText("Active model mistral-5-flash")).toBeTruthy();
  fireEvent.click(screen.getByRole("checkbox", { name: /enable reasoning/i }));
  await waitFor(() => expect(screen.getByRole("checkbox", { name: /enable reasoning/i })).toHaveProperty("checked", true));
  expect(invoke).toHaveBeenCalledWith("set_llm_model", {
    provider: "mistral", preferences: { model: "mistral-5-flash", reasoning: true },
  });

  fireEvent.change(model, { target: { value: "mistral-5-nano" } });
  await waitFor(() => expect(model).toHaveProperty("value", "mistral-5-nano"));
  expect(invoke).toHaveBeenCalledWith("set_llm_model", {
    provider: "mistral", preferences: { model: "mistral-5-nano", reasoning: true },
  });
  fireEvent.change(model, { target: { value: "compatible-model" } });
  await waitFor(() => expect(screen.queryByRole("checkbox", { name: /enable reasoning/i })).toBeNull());
  expect(invoke).toHaveBeenCalledWith("set_llm_model", {
    provider: "mistral", preferences: { model: "compatible-model", reasoning: false },
  });
});


it("switches the settings language to Italian and back to English", () => {
  render(<SettingsPanel />);
  fireEvent.change(screen.getByLabelText("Language"), { target: { value: "it" } });
  expect(screen.getByRole("heading", { name: "Impostazioni" })).toBeTruthy();
  expect(localStorage.getItem("noah-locale")).toBe("it");
  fireEvent.change(screen.getByLabelText("Lingua"), { target: { value: "en" } });
  expect(screen.getByRole("heading", { name: "Settings" })).toBeTruthy();
});
