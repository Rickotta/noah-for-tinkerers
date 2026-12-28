import { useEffect, useCallback, useRef } from "react";
import { listen } from "@tauri-apps/api/event";
import { useSessionStore } from "../stores/sessionStore";
import { useChatStore } from "../stores/chatStore";
import * as commands from "../lib/tauri-commands";
import type { ApprovalRequest } from "../lib/tauri-commands";
import { useLocale } from "../i18n";

const manualApprovalReasons: Partial<Record<string, string>> = {
  external_tool_run: "approval.externalDiagnosticReason",
  external_tool_import: "approval.externalImportReason",
  external_tool_propose_profile: "approval.externalProfileReason",
  external_tool_activate_profile: "approval.externalActivateReason",
  win_restart_spooler: "approval.restartSpoolerReason",
};

export function ActionApproval() {
  const { t } = useLocale();
  const pendingApproval = useSessionStore((s) => s.pendingApproval);
  const manualReason = pendingApproval && manualApprovalReasons[pendingApproval.tool_name];
  const needsManualApproval = Boolean(manualReason);
  const setPendingApproval = useSessionStore((s) => s.setPendingApproval);
  const autoConfirm = useSessionStore((s) => s.autoConfirm);
  const setAutoConfirm = useSessionStore((s) => s.setAutoConfirm);
  const addMessage = useChatStore((s) => s.addMessage);
  // Tracks approval_ids we've already emitted a system message for, so
  // a duplicate event from the backend OR an autoConfirm/manual-click
  // race condition can't print "Approved: X" twice in the chat. Resets
  // never — approval_ids are server-issued UUID-shaped so collisions
  // across a session lifetime are not a concern.
  const handledApprovalIds = useRef<Set<string>>(new Set());

  // Listen for approval requests from the Tauri backend
  useEffect(() => {
    const unlisten = listen<ApprovalRequest>(
      "approval-request",
      (event) => {
        // Drop duplicate emissions of the same approval_id outright —
        // covers the case where the backend retries firing the event
        // after a transient state hiccup. The user already saw and
        // (presumably) responded to the first one.
        if (handledApprovalIds.current.has(event.payload.approval_id)) {
          return;
        }
        setPendingApproval(event.payload);
      },
    );

    return () => {
      unlisten.then((fn) => fn());
    };
  }, [setPendingApproval]);

  const handleApprove = useCallback(async (dontAskAgain?: boolean) => {
    if (!pendingApproval) return;
    // Idempotency guard. If something fires handleApprove twice for the
    // same approval (StrictMode double-render, autoConfirm useEffect
    // racing with a manual click, etc.) we want exactly one chat row.
    if (handledApprovalIds.current.has(pendingApproval.approval_id)) {
      setPendingApproval(null);
      return;
    }
    handledApprovalIds.current.add(pendingApproval.approval_id);
    if (dontAskAgain) {
      setAutoConfirm(true);
    }
    try {
      await commands.approveAction(pendingApproval.approval_id);
      addMessage({
        role: "system",
        content: t("approval.approved", { reason: pendingApproval.reason || t("approval.defaultApproved") }),
      });
    } catch (err) {
      console.error("Failed to approve action:", err);
    } finally {
      setPendingApproval(null);
    }
  }, [pendingApproval, setPendingApproval, setAutoConfirm, addMessage, t]);

  const handleDeny = useCallback(async () => {
    if (!pendingApproval) return;
    if (handledApprovalIds.current.has(pendingApproval.approval_id)) {
      setPendingApproval(null);
      return;
    }
    handledApprovalIds.current.add(pendingApproval.approval_id);
    try {
      await commands.denyAction(pendingApproval.approval_id);
      addMessage({
        role: "system",
        content: t("approval.skipped", { reason: pendingApproval.reason || t("approval.defaultSkipped") }),
      });
    } catch (err) {
      console.error("Failed to deny action:", err);
    } finally {
      setPendingApproval(null);
    }
  }, [pendingApproval, setPendingApproval, addMessage, t]);

  // Auto-approve when "don't ask again" is active.
  useEffect(() => {
    if (pendingApproval && autoConfirm && !needsManualApproval) {
      handleApprove();
    }
  }, [pendingApproval, autoConfirm, needsManualApproval, handleApprove]);

  // Handle Escape key to deny
  useEffect(() => {
    if (!pendingApproval) return;
    const handleKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") handleDeny();
    };
    window.addEventListener("keydown", handleKey);
    return () => window.removeEventListener("keydown", handleKey);
  }, [pendingApproval, handleDeny]);

  // Don't show modal when auto-approving
  if (!pendingApproval || (autoConfirm && !needsManualApproval)) return null;

  const reason = manualReason
    ? t(manualReason)
    : pendingApproval.reason || t("approval.defaultReason");

  const parameters = pendingApproval.parameters;
  const profile = parameters.profile as {
    args?: unknown;
    elevated?: boolean;
    destructive?: boolean;
    approved_sha256?: string;
    report?: string;
  } | undefined;
  const hash = parameters.sha256 ?? profile?.approved_sha256;

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-bg-overlay backdrop-blur-sm animate-fade-in">
      <div className="bg-bg-secondary border border-border-primary rounded-2xl shadow-2xl w-full max-w-sm mx-4 overflow-hidden">
        {/* Header */}
        <div className="px-6 pt-5 pb-2">
          <div className="flex items-center gap-3">
            <div className="w-10 h-10 rounded-xl bg-accent-amber/15 flex items-center justify-center flex-shrink-0">
              <svg
                width="20"
                height="20"
                viewBox="0 0 20 20"
                fill="none"
                xmlns="http://www.w3.org/2000/svg"
              >
                <path
                  d="M10 2L1 18H19L10 2Z"
                  stroke="#f59e0b"
                  strokeWidth="1.5"
                  fill="none"
                />
                <path d="M9 8H11V12H9V8ZM9 14H11V16H9V14Z" fill="#f59e0b" />
              </svg>
            </div>
            <h2 className="text-sm font-semibold text-text-primary">
              {t("approval.title")}
            </h2>
          </div>
        </div>

        {/* Reason — the main content */}
        <div className="px-6 py-4">
          <p className="text-sm text-text-primary leading-relaxed">
            {reason}
          </p>
          {pendingApproval.tool_name === "win_restart_spooler" && (
            <p className="mt-2 text-caption">{t(parameters.operation === "start" ? "approval.spoolerStart" : "approval.spoolerRestart")}</p>
          )}
          {needsManualApproval && typeof parameters.path === "string" && (
            <div className="mt-2 text-caption break-all">
              <code>{parameters.path}</code>
              {typeof hash === "string" && <div><code>SHA-256 {hash}</code></div>}
              {Array.isArray(profile?.args) && profile.args.length > 0 && <div><code>{JSON.stringify(profile.args)}</code></div>}
              {profile?.report && <p>{t("approval.diagnosticReport", { path: profile.report })}</p>}
              {profile?.elevated && <p>{t("approval.elevatedDiagnostic")}</p>}
              {profile?.destructive && <p>{t("approval.destructiveDiagnostic")}</p>}
            </div>
          )}
        </div>

        {/* Actions — three buttons */}
        <div className="px-6 py-4 flex items-center justify-end gap-2 border-t border-border-primary">
          <button
            onClick={handleDeny}
            className="px-4 py-2 rounded-lg text-sm text-text-secondary bg-bg-tertiary hover:bg-bg-tertiary/80 transition-colors cursor-pointer"
          >
            {t("approval.deny")}
          </button>
          <button
            onClick={() => handleApprove()}
            className="btn-launch px-4 py-2 rounded-lg text-sm cursor-pointer"
          >
            {t("approval.approve")}
          </button>
          {!needsManualApproval && <button
            onClick={() => handleApprove(true)}
            className="px-4 py-2 rounded-lg text-sm transition-colors cursor-pointer"
            style={{
              color: "var(--color-accent-indigo)",
              border: "1px solid rgba(120, 120, 128, 0.4)",
              background: "transparent",
            }}
          >
            {t("approval.approveAll")}
          </button>}
        </div>
      </div>
    </div>
  );
}
