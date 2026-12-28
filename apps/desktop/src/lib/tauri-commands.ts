import { invoke } from "@tauri-apps/api/core";

// ── Types mirroring Rust backend ──

export interface ChangeEntry {
  id: string;
  session_id: string;
  description: string;
  tool_name: string;
  timestamp: number;
  undone: boolean;
}

export interface ApprovalRequest {
  approval_id: string;
  tool_name: string;
  description: string;
  parameters: Record<string, unknown>;
  reason: string;
}

export interface SessionInfo {
  id: string;
  created_at: string;
  message_count: number;
}

export interface SessionRecord {
  id: string;
  created_at: string;
  ended_at: string | null;
  title: string | null;
  message_count: number;
  change_count: number;
  resolved: boolean | null;
}

export interface MessageRecord {
  id: string;
  session_id: string;
  role: string;
  content: string;
  timestamp: string;
  action_taken: boolean;
  action_confirmation: boolean;
}

export interface KnowledgeEntry {
  category: string;
  filename: string;
  path: string;
  title: string;
  playbook_type?: string | null;
  description?: string | null;
  emoji?: string | null;
}

// ── UI Protocol Types ──

export type AssistantActionType = "RUN_STEP" | "WAIT_FOR_USER";

export interface AssistantQuestionOption {
  label: string;
  description: string;
}

export interface AssistantTextInput {
  placeholder?: string;
  default?: string;
}

export interface AssistantSecureInput {
  placeholder?: string;
  secret_name: string;
}

export interface AssistantQuestion {
  question: string;
  header: string;
  options?: AssistantQuestionOption[];
  text_input?: AssistantTextInput;
  secure_input?: AssistantSecureInput;
  multiSelect?: boolean;
}

export interface AssistantCardAction {
  label: string;
  type: AssistantActionType;
}

export interface PlaybookProgressStep {
  number: number;
  label: string;
}

export interface PlaybookProgress {
  step: number;
  total: number;
  label: string;
  /** All steps in the playbook for stepper UI. */
  all_steps?: PlaybookProgressStep[];
  /** Playbook slug name. */
  playbook_name?: string;
  /** Emoji icon from frontmatter. */
  emoji?: string;
  /** Playbook description from frontmatter. */
  description?: string;
}

/** Color of a Finding's value. Mirror of `Tone` in parseResponse.
 *  Default is `neutral`. */
export type AssistantTone = "good" | "warn" | "bad" | "neutral";

/** A diagnostic fact rendered as a label/value tile in the Findings grid. */
export interface AssistantFinding {
  label: string;
  value: string;
  tone?: AssistantTone;
  /** Sub-line below the value (qualifier or paired secondary value). */
  sub?: string;
}

/** A single step in an ordered remediation plan. */
export interface AssistantStep {
  label: string;
  status?: "pending" | "active" | "done";
  detail?: string;
}

export interface AssistantUiSpa {
  kind: "spa";
  situation: string;
  /** Optional structured diagnostic facts. */
  findings?: AssistantFinding[];
  /** Optional ordered plan; preferred over `plan` when present. */
  steps?: AssistantStep[];
  /** Legacy free-form markdown plan; fallback when `steps` absent. */
  plan?: string;
  action: AssistantCardAction;
  progress?: PlaybookProgress;
  qr_data?: string;
}

export interface AssistantUiUserQuestion {
  kind: "user_question";
  questions: AssistantQuestion[];
  progress?: PlaybookProgress;
}

export interface AssistantUiInfo {
  kind: "done" | "info";
  summary: string;
  /** Optional structured facts shown on completion / info cards.
   *  Only populated for `kind === "done"`. */
  findings?: AssistantFinding[];
  progress?: PlaybookProgress;
}

export type AssistantUiPayload =
  | AssistantUiSpa
  | AssistantUiUserQuestion
  | AssistantUiInfo;

export interface SendMessageV2Result {
  text: string;
  assistant_ui?: AssistantUiPayload;
}

export type UserEventType =
  | "USER_CONFIRM"
  | "USER_SKIP_OPTIONAL"
  | "USER_ANSWER_QUESTION";

// ── Tauri Command Wrappers ──

export async function createSession(): Promise<SessionInfo> {
  return await invoke<SessionInfo>("create_session");
}

export async function sendMessage(
  sessionId: string,
  message: string,
  isConfirmation?: boolean,
): Promise<string> {
  return await invoke<string>("send_message", {
    sessionId,
    message,
    isConfirmation,
  });
}

export async function approveAction(approvalId: string): Promise<void> {
  await invoke<void>("approve_action", { approvalId });
}

export async function denyAction(approvalId: string): Promise<void> {
  await invoke<void>("deny_action", { approvalId });
}

export async function getChanges(sessionId: string): Promise<ChangeEntry[]> {
  return await invoke<ChangeEntry[]>("get_changes", { sessionId });
}

export async function undoChange(changeId: string): Promise<void> {
  await invoke<void>("undo_change", { changeId });
}

export async function endSession(sessionId: string): Promise<void> {
  await invoke<void>("end_session", { sessionId });
}

export async function deleteSession(sessionId: string): Promise<void> {
  await invoke<void>("delete_session", { sessionId });
}

export async function renameSession(sessionId: string, title: string): Promise<void> {
  await invoke<void>("rename_session", { sessionId, title });
}

export async function listSessions(): Promise<SessionRecord[]> {
  return await invoke<SessionRecord[]>("list_sessions");
}

export async function getSessionMessages(
  sessionId: string,
): Promise<MessageRecord[]> {
  return await invoke<MessageRecord[]>("get_session_messages", { sessionId });
}

export async function markResolved(
  sessionId: string,
  resolved: boolean,
): Promise<void> {
  await invoke<void>("mark_resolved", { sessionId, resolved });
}

export async function exportSession(sessionId: string): Promise<string> {
  return await invoke<string>("export_session", { sessionId });
}

export async function getSessionSummary(sessionId: string): Promise<string> {
  return await invoke<string>("get_session_summary", { sessionId });
}

export type LlmProvider = "anthropic" | "openai" | "deepseek" | "mistral";

export type LlmModelPreferences = {
  model: string | null;
  reasoning: boolean;
};

export type LlmModelOptions = LlmModelPreferences & {
  default_model: string;
  options: { id: string; label: string; reasoning: boolean }[];
};

export function getLlmModel(provider: LlmProvider): Promise<LlmModelOptions> {
  return invoke<LlmModelOptions>("get_llm_model", { provider });
}

export function setLlmModel(provider: LlmProvider, preferences: LlmModelPreferences): Promise<void> {
  return invoke<void>("set_llm_model", { provider, preferences });
}

export async function getLlmProvider(): Promise<LlmProvider> {
  return invoke<LlmProvider>("get_llm_provider");
}

export async function setLlmProvider(provider: LlmProvider): Promise<boolean> {
  return invoke<boolean>("set_llm_provider", { provider });
}

export async function hasApiKey(): Promise<boolean> {
  return await invoke<boolean>("has_api_key");
}

export async function setApiKey(apiKey: string): Promise<void> {
  await invoke<void>("set_api_key", { apiKey });
}

export async function getAuthMode(): Promise<"api_key" | "openai_api_key" | "deepseek_api_key" | "mistral_api_key"> {
  return await invoke<"api_key" | "openai_api_key" | "deepseek_api_key" | "mistral_api_key">("get_auth_mode");
}

export async function clearAuth(): Promise<void> {
  await invoke<void>("clear_auth");
}

export async function listKnowledge(
  category?: string,
): Promise<KnowledgeEntry[]> {
  return await invoke<KnowledgeEntry[]>("list_knowledge", { category });
}

export async function readKnowledgeFile(path: string): Promise<string> {
  return await invoke<string>("read_knowledge_file", { path });
}

export async function deleteKnowledgeFile(path: string): Promise<void> {
  await invoke<void>("delete_knowledge_file", { path });
}

export async function getAppVersion(): Promise<string> {
  return await invoke<string>("get_app_version");
}

export async function getBuildCommit(): Promise<string | null> {
  return await invoke<string | null>("get_build_commit");
}

export async function cancelProcessing(sessionId?: string): Promise<void> {
  await invoke<void>("cancel_processing", sessionId ? { sessionId } : undefined);
}

export async function getTelemetryConsent(): Promise<boolean> {
  return await invoke<boolean>("get_telemetry_consent");
}

export async function setTelemetryConsent(enabled: boolean): Promise<void> {
  await invoke<void>("set_telemetry_consent", { enabled });
}

export async function trackEvent(
  eventType: string,
  data: string = "{}",
): Promise<void> {
  await invoke<void>("track_event", { eventType, data });
}

// ── Anonymous usage statistics (opt-out, default ON) ──

export async function getByokTelemetryEnabled(): Promise<boolean> {
  return await invoke<boolean>("get_byok_telemetry_enabled");
}

export async function setByokTelemetryEnabled(enabled: boolean): Promise<void> {
  await invoke<void>("set_byok_telemetry_enabled", { enabled });
}

/** Fire the single anonymous "issue fixed" event. Best-effort, gated on
 *  the opt-out toggle in the backend; carries no identifiers. */
export async function notifyIssueFixed(): Promise<void> {
  await invoke<void>("notify_issue_fixed");
}

export interface TraceSummary {
  timestamp: string;
  request: string;
  response: string;
}

export interface FeedbackContext {
  version: string;
  os: string;
  traces: TraceSummary[];
}

export async function getFeedbackContext(): Promise<FeedbackContext> {
  return await invoke<FeedbackContext>("get_feedback_context");
}

// ── Scanner / Diagnostics ──

export interface ScanJobRecord {
  id: string;
  scan_type: string;
  status: string;
  progress_pct: number;
  progress_detail: string | null;
  budget_secs: number | null;
  started_at: string | null;
  updated_at: string | null;
  completed_at: string | null;
  config: string | null;
}

export async function getScanJobs(): Promise<ScanJobRecord[]> {
  return await invoke<ScanJobRecord[]>("get_scan_jobs");
}

export async function triggerScan(scanType: string): Promise<string> {
  return await invoke<string>("trigger_scan", { scanType });
}

export async function pauseScan(scanType: string): Promise<void> {
  await invoke<void>("pause_scan", { scanType });
}

export async function resumeScan(scanType: string): Promise<void> {
  await invoke<void>("resume_scan", { scanType });
}

// ── Dashboard Link ──

export interface DashboardStatus {
  linked: boolean;
  url?: string;
  device_id?: string;
  fleet_name?: string;
  linked_at?: string;
}

export async function linkDashboard(enrollmentUrl: string): Promise<string> {
  return await invoke<string>("link_dashboard", { enrollmentUrl });
}

export async function unlinkDashboard(): Promise<void> {
  await invoke<void>("unlink_dashboard");
}

export async function getDashboardStatus(): Promise<DashboardStatus> {
  const json = await invoke<string>("get_dashboard_status");
  return JSON.parse(json);
}

// ── V2 Agent Commands ──

export async function sendMessageV2(
  sessionId: string,
  message: string,
  isConfirmation?: boolean,
  locale?: string,
): Promise<SendMessageV2Result> {
  return await invoke<SendMessageV2Result>("send_message_v2", {
    sessionId,
    message,
    isConfirmation,
    ...(locale && { locale }),
  });
}

export async function sendUserEvent(
  sessionId: string,
  eventType: UserEventType,
  payload?: string,
  locale?: string,
): Promise<SendMessageV2Result> {
  return await invoke<SendMessageV2Result>("send_user_event", {
    sessionId,
    eventType,
    payload,
    ...(locale && { locale }),
  });
}

export async function recordActionConfirmation(
  sessionId: string,
  message: string,
): Promise<void> {
  await invoke<void>("record_action_confirmation", { sessionId, message });
}

export async function setMenuLocale(locale: string): Promise<void> {
  return invoke("set_menu_locale", { locale });
}

export async function setLocale(sessionId: string, locale: string): Promise<void> {
  return invoke("set_locale", { sessionId, locale });
}

export async function setSessionMode(sessionId: string, mode: "default" | "learn"): Promise<void> {
  return invoke("set_session_mode", { sessionId, mode });
}

export async function storeSecret(
  sessionId: string,
  secretName: string,
  secretValue: string,
): Promise<void> {
  await invoke<void>("store_secret", { sessionId, secretName, secretValue });
}

export interface PortableInfo {
  cases: Array<{ id: string; created: string | null; active: boolean }>;
  reports: string;
}

export interface PortableCatalog {
  tools: Array<{
    path: string; name: string; adapter: string | null; version: string | null;
    sha256: string | null; status: string;
  }>;
  adapters: Array<{ id: string; name: string; report: string }>;
}

export function portableInfo(): Promise<PortableInfo | null> {
  return invoke("portable_info");
}

export function portableCatalog(): Promise<PortableCatalog> {
  return invoke("portable_catalog");
}

export function portableOpenCase(id?: string): Promise<void> {
  return invoke("portable_open_case", { id });
}

export function portableDeleteCase(id: string): Promise<void> {
  return invoke("portable_delete_case", { id });
}

export function portableApproveIdentity(path: string, sha256: string, version: string): Promise<void> {
  return invoke("portable_approve_identity", { path, sha256, version });
}

export function portableImportArchive(path: string, sha256: string): Promise<void> {
  return invoke("portable_import_archive", { path, sha256 });
}

export function portablePreviewDocument(path: string): Promise<string> {
  return invoke("portable_preview_document", { path });
}
