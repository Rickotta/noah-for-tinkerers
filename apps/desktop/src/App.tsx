import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import * as commands from "./lib/tauri-commands";
import { useSession } from "./hooks/useSession";
import { ChatPanel } from "./components/ChatPanel";
import { MainTitleBar } from "./components/MainTitleBar";
import { ActionApproval } from "./components/ActionApproval";
import { Sidebar } from "./components/Sidebar";
import { KnowledgeView } from "./components/KnowledgePanel";
import { DebugPanel } from "./components/DebugPanel";
import { PortableTools } from "./components/PortableTools";
import { SettingsPanel } from "./components/SettingsPanel";
import { SessionSummary } from "./components/SessionSummary";
import { useSessionStore } from "./stores/sessionStore";
import { TilePickerScreen } from "./components/TilePickerScreen";
import { ApiKeyOnboarding } from "./components/ApiKeyOnboarding";
import { useDebugStore, type DebugEvent } from "./stores/debugStore";
import { useTheme } from "./hooks/useTheme";
import { useZoom } from "./hooks/useZoom";
import { useLocale } from "./i18n";
import { isMac } from "./lib/platform";

function dismissSplash() {
  const splash = document.getElementById("splash");
  if (splash) {
    splash.classList.add("fade-out");
    setTimeout(() => splash.remove(), 300);
  }
}

function App() {
  const [portable, setPortable] = useState<boolean | null>(null);
  const [toolPanel, setToolPanel] = useState(false);
  const [needsSetup, setNeedsSetup] = useState<boolean | null>(null);
  const [hasApiKey, setHasApiKey] = useState<boolean | null>(null);
  useTheme(); // Apply saved theme on mount (before setup screen too)
  const { locale } = useLocale();
  useEffect(() => {
    if (isMac) commands.setMenuLocale(locale).catch(() => {});
  }, [locale]);

  // First-launch gate (BYOK): show the TilePicker problem-picker only when
  // the user has no prior chat history. It's a friendly "pick a problem"
  // entry point that seeds the first chat turn — it does NOT gate access
  // and never asks the user for an account. Any prior session → straight to
  // the app. A failed probe fails *open* (skip the picker) so nobody is
  // stranded on the gate.
  useEffect(() => {
    commands.portableInfo().then((info) => setPortable(Boolean(info))).catch(() => setPortable(false));
    commands
      .listSessions()
      .then((sessions) => setNeedsSetup(sessions.length === 0))
      .catch(() => setNeedsSetup(false));
    // BYOK key gate: Noah uses the selected provider’s credential. Treat a probe
    // failure as "no key" so a brand-new user lands on the key screen rather
    // than in a chat whose first LLM call would fail.
    commands
      .hasApiKey()
      .then(setHasApiKey)
      .catch(() => setHasApiKey(false));
  }, []);

  // Dismiss the splash only once BOTH gates resolve (avoids a blank flash).
  useEffect(() => {
    if (needsSetup !== null && hasApiKey !== null && portable !== null) dismissSplash();
  }, [needsSetup, hasApiKey, portable]);

  // Still checking → keep the splash up.
  if (needsSetup === null || hasApiKey === null || portable === null) return null;

  // No API key yet → key gate (the BYOK analog of the paywall moment). Once a
  // valid key is saved we continue into the normal first-run flow.
  if (portable && toolPanel) {
    return <div className="flex h-screen bg-bg-primary text-text-primary"><PortableTools onClose={() => setToolPanel(false)} /></div>;
  }
  if (!hasApiKey) {
    return <ApiKeyOnboarding portable={portable} onTools={() => setToolPanel(true)} onComplete={() => setHasApiKey(true)} />;
  }

  // First run → problem picker. Seeds the first chat turn, then drops into the app.
  if (needsSetup && !portable) {
    return <TilePickerScreen onComplete={() => setNeedsSetup(false)} />;
  }

  return <MainApp portable={portable} />;
}

function MainApp({ portable }: { portable: boolean }) {
  const zoom = useZoom(); // CSS-based zoom via Cmd+/-/0
  const session = useSession();
  const { tArray } = useLocale();
  const activeView = useSessionStore((s) => s.activeView);
  const addEvent = useDebugStore((s) => s.addEvent);
  const toggle = useDebugStore((s) => s.toggle);

  // Set a random cheeky window title on mount.
  useEffect(() => {
    const titles = tArray("windowTitles");
    const title = titles[Math.floor(Math.random() * titles.length)] ?? "Noah";
    getCurrentWindow().setTitle(title).catch(() => {});
  }, [tArray]);

  // Listen for debug-log events from the Rust backend.
  useEffect(() => {
    const unlisten = listen<DebugEvent>("debug-log", (e) => {
      addEvent(e.payload);
    });
    return () => {
      unlisten.then((fn) => fn());
    };
  }, [addEvent]);

  // Cmd+D / Ctrl+D keyboard shortcut to toggle debug panel.
  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key === "d") {
        e.preventDefault();
        toggle();
      }
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, [toggle]);

  return (
    <div className="flex flex-col h-screen bg-bg-primary text-text-primary">
      <MainTitleBar />

      {/* Body: sidebar + main content */}
      <div className="flex flex-1 min-h-0 relative">
        <Sidebar session={session} portable={portable} />

        {/* Only the main content area zooms — title bar & sidebar stay fixed */}
        <div className="flex flex-col flex-1 min-w-0 origin-top-left" style={{ zoom }}>
          <SessionSummary />
          {activeView === "diagnostics" ? (
            <PortableTools portable={portable} onClose={() => useSessionStore.getState().setActiveView("chat")} />
          ) : !portable && activeView === "knowledge" ? (
            <KnowledgeView onNewKnowledge={async () => {
              useSessionStore.getState().setActiveView("chat");
              await session.startNewProblem("learn");
            }} />
          ) : activeView === "settings" ? (
            <SettingsPanel portable={portable} />
          ) : (
            <ChatPanel />
          )}
          <DebugPanel />
          <ActionApproval />
        </div>
      </div>
    </div>
  );
}

export default App;
