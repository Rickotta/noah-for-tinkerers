import { useEffect, useState } from "react";
import { useLocale } from "../i18n";
import * as commands from "../lib/tauri-commands";

export function PortableTools({ onClose, portable = true }: { onClose: () => void; portable?: boolean }) {
  const { t, locale } = useLocale();
  const [info, setInfo] = useState<commands.PortableInfo | null>(null);
  const [catalog, setCatalog] = useState<commands.PortableCatalog | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const [review, setReview] = useState<string | null>(null);
  const [version, setVersion] = useState("");
  const [document, setDocument] = useState<{ path: string; text: string } | null>(null);
  const [importing, setImporting] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);

  async function refresh() {
    setBusy(true);
    setError(false);
    try {
      const [nextInfo, nextCatalog] = await Promise.all([portable ? commands.portableInfo() : Promise.resolve(null), commands.portableCatalog()]);
      setInfo(nextInfo);
      setCatalog(nextCatalog);
    } catch {
      setError(true);
    } finally {
      setBusy(false);
    }
  }

  useEffect(() => {
    void refresh();
    const updateCatalog = () => {
      if (window.document.visibilityState === "visible") commands.portableCatalog().then(setCatalog).catch(() => undefined);
    };
    const timer = window.setInterval(updateCatalog, 15000);
    window.addEventListener("focus", updateCatalog);
    return () => {
      window.clearInterval(timer);
      window.removeEventListener("focus", updateCatalog);
    };
  }, []);

  async function open(id?: string) {
    setBusy(true);
    try {
      await commands.portableOpenCase(id);
    } catch {
      setBusy(false);
      setError(true);
    }
  }

  async function approve(tool: commands.PortableCatalog["tools"][number]) {
    if (!tool.sha256) return;
    setBusy(true);
    try {
      await commands.portableApproveIdentity(tool.path, tool.sha256, version);
      setReview(null);
      setVersion("");
      await refresh();
    } catch {
      setBusy(false);
      setError(true);
    }
  }

  async function importArchive(path: string, sha256: string) {
    setBusy(true);
    setError(false);
    try {
      await commands.portableImportArchive(path, sha256);
      setImporting(null);
      await refresh();
    } catch {
      setBusy(false);
      setError(true);
    }
  }

  async function previewDocument(path: string) {
    setBusy(true);
    setError(false);
    try {
      setDocument({ path, text: await commands.portablePreviewDocument(path) });
    } catch {
      setError(true);
    } finally {
      setBusy(false);
    }
  }

  async function remove(id: string) {
    setBusy(true);
    try {
      await commands.portableDeleteCase(id);
      setDeleting(null);
      await refresh();
    } catch {
      setBusy(false);
      setError(true);
    }
  }

  const button = "rounded-input border border-border-primary px-3 py-1.5 text-caption text-text-primary disabled:opacity-50";
  return (
    <main className="flex-1 min-h-0 overflow-y-auto p-6">
      <header className="flex items-start justify-between gap-4 mb-5">
        <div>
          <h1 className="text-xl font-semibold">{t("portable.title")}</h1>
          <p className="text-caption text-text-muted mt-2">{t("portable.description")}</p>
        </div>
        <button className={button} onClick={onClose}>{t("portable.back")}</button>
      </header>
      <button className={button} disabled={busy} onClick={() => void refresh()}>
        {t(busy ? "portable.working" : "portable.refresh")}
      </button>
      {error && <p role="alert" className="text-accent-red text-caption mt-3">{t("portable.error")}</p>}

      <section className="mt-6">
        <h2 className="font-semibold">{t("portable.detected")}</h2>
        {catalog?.tools.length === 0 && <p className="text-caption text-text-muted mt-2">{t("portable.empty")}</p>}
        <ul className="divide-y divide-border-primary">
          {catalog?.tools.map((tool) => (
            <li className="py-2" key={tool.path}>
              <p className="text-caption font-medium">
                {tool.name}{tool.version && ` · ${tool.version}`} · {t(`portable.status.${tool.status}`)}
              </p>
              <p className="text-micro text-text-muted break-all"><code>{tool.path}</code></p>
              {tool.adapter && <p className="text-micro text-text-muted">{t(`portable.dependencies.${tool.adapter}`)}</p>}
              {tool.sha256 && <p className="text-micro text-text-muted break-all"><code>SHA-256 {tool.sha256}</code></p>}
              {tool.sha256 && tool.path.toLowerCase().endsWith(".exe") && tool.status !== "identity_matched" && (
                review === tool.path ? (
                  <div className="mt-2 flex flex-wrap items-center gap-2">
                    <p className="w-full text-micro text-text-muted">{t("portable.identityHelp")}</p>
                    <input className="rounded-input border border-border-primary px-2 py-1 text-caption bg-bg-input"
                      aria-label={t("portable.version")} placeholder={t("portable.version")} maxLength={40}
                      value={version} onChange={(event) => setVersion(event.target.value)} />
                    <button className={button} disabled={busy} onClick={() => void approve(tool)}>{t("portable.recordHash")}</button>
                    <button className={button} onClick={() => setReview(null)}>{t("sidebar.cancel")}</button>
                  </div>
                ) : <button className={button + " mt-2"} disabled={busy}
                  onClick={() => { setReview(tool.path); setVersion(""); }}>{t("portable.reviewIdentity")}</button>
              )}
              {tool.status === "archive_only" && tool.sha256 && (importing === tool.path ? (
                <div className="mt-2 flex flex-wrap items-center gap-2">
                  <p className="w-full text-micro text-text-muted">{t("portable.importArchiveHelp")}</p>
                  <button className={button} disabled={busy}
                    onClick={() => tool.sha256 && void importArchive(tool.path, tool.sha256)}>{t("portable.confirmImport")}</button>
                  <button className={button} onClick={() => setImporting(null)}>{t("sidebar.cancel")}</button>
                </div>
              ) : (
                <button className={button + " mt-2"} disabled={busy}
                  onClick={() => setImporting(tool.path)}>{t("portable.importArchive")}</button>
              ))}
              {tool.status === "documentation" && /[.](md|txt)$/i.test(tool.path) && (
                <button className={button + " mt-2"} disabled={busy}
                  onClick={() => void previewDocument(tool.path)}>{t("portable.previewDocument")}</button>
              )}
              {document?.path === tool.path && (
                <div className="mt-2">
                  <pre className="max-h-72 overflow-auto whitespace-pre-wrap break-words rounded-input bg-bg-input p-3 text-caption">{document.text}</pre>
                  <button className={button + " mt-2"} onClick={() => setDocument(null)}>{t("portable.closeDocument")}</button>
                </div>
              )}
            </li>
          ))}
        </ul>
      </section>

      <section className="mt-6">
        <h2 className="font-semibold">{t("portable.reports")}</h2>
        <p className="text-caption text-text-muted mt-2">{t("portable.importHelp")}</p>
        <p className="text-caption break-all mt-2"><code>{info?.reports}</code></p>
        <ul className="mt-2 text-caption text-text-muted">
          {catalog?.adapters.map((adapter) => (
            <li key={adapter.id}>{adapter.name} · <code>{adapter.report}</code></li>
          ))}
        </ul>
      </section>

      <section className="mt-6">
        <div className="flex items-center justify-between gap-4">
          <h2 className="font-semibold">{t("portable.cases")}</h2>
          <button className={button} disabled={busy} onClick={() => void open()}>{t("portable.newCase")}</button>
        </div>
        <p className="text-caption text-text-muted my-2">{t("portable.caseHelp")}</p>
        <ul className="divide-y divide-border-primary">
          {info?.cases.map((entry) => (
            <li key={entry.id} className="py-2 flex flex-wrap items-center justify-between gap-2">
              <div>
                <p className="text-caption">{entry.created ? new Date(entry.created).toLocaleString(locale) : entry.id}</p>
                <code className="text-micro text-text-muted">{entry.id}</code>
              </div>
              {entry.active ? <span className="text-caption">{t("portable.active")}</span> : deleting === entry.id ? (
                <div className="flex gap-2">
                  <button className={button} disabled={busy} onClick={() => void remove(entry.id)}>{t("portable.deletePermanently")}</button>
                  <button className={button} onClick={() => setDeleting(null)}>{t("sidebar.cancel")}</button>
                </div>
              ) : (
                <div className="flex gap-2">
                  <button className={button} disabled={busy} onClick={() => void open(entry.id)}>{t("portable.open")}</button>
                  <button className={button} disabled={busy} onClick={() => setDeleting(entry.id)}>{t("sidebar.delete")}</button>
                </div>
              )}
            </li>
          ))}
        </ul>
      </section>
    </main>
  );
}
