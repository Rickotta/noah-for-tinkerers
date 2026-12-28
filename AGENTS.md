# AGENTS.md

This repo is **Noah for Tinkerers** — the open-source, bring-your-own-key build of Noah (a
Tauri desktop app that safely fixes computer problems with Claude). The in-app assistant is
named "Noah"; the product/distribution is "Noah for Tinkerers". There is no backend — the app
talks directly to the selected provider with the user's own API key. (The paid product lives in a separate
private repo; don't reintroduce billing/paywall/account code here.)

## Commit Policy
- **Commit after every meaningful change.** Bug fix, feature, refactor — commit it immediately. Don't batch unrelated changes.
- Use conventional commits: `feat:`, `fix:`, `chore:`, `refactor:`, `docs:`, `test:`.
- Keep commits atomic — one logical change per commit.

## Code Style
- Rust: follow existing patterns. `#[cfg]`-gate platform code. Graceful fallback over panics.
- TypeScript/React: functional components, zustand stores, Tailwind classes.
- No over-engineering. Minimum code for the current task.

## Testing
- Run `cargo test --workspace` after Rust changes.
- Run `npx tsc --noEmit` after frontend changes.
- Don't commit code that fails tests or type-checking.

## Version & Release
- App version lives in 3 files — keep in sync: `apps/desktop/src-tauri/tauri.conf.json`, `apps/desktop/package.json`, `apps/desktop/src-tauri/Cargo.toml`. (`crates/noah-tools/Cargo.toml` versions independently — don't touch it.)
- Tag format: `v{VERSION}`. Releases publish as **prereleases** to the BYOK update channel (`onnoah.app/byok`); see CONTRIBUTING.md → "Cutting a release". Use `node scripts/release.mjs` to build + publish.

## Project Structure
- `apps/desktop/src/` — React frontend (Vite + Tailwind)
- `apps/desktop/src-tauri/src/` — Rust backend (Tauri 2)
- `crates/noah-tools/` — shared tool traits
- Platform tools: `src-tauri/src/platform/{macos,windows}/`

## Windows Portable
- Keep the installed and USB distributions on the same Tauri binary and frontend. Select portable mode before WebView initialization.
- Keep per-intervention journals, WebView data and reports in the portable layout. Keep portable keys in process memory.
- Share one dynamic `Tools` catalog and native runner across installed and portable Windows. Scan without executing, validate ZIPs before import, and reject reparse points and linked executables.
- Keep the launcher separate from the shell. Accept only a catalog path from the model. Read arguments from a local profile. Bind remembered approval to the executable SHA-256, path and profile in shared catalog configuration. Keep the operation audit in SQLite. Require per-run approval for elevated and destructive profiles.
- Start Windows processes with an explicit credentials-free environment and a Job Object for cancellation. Use the one-shot UAC worker for elevated profiles. Scope jobs and evidence to the session. Journal queued and terminal operations through SQLite. Keep raw captures local and expose bounded, typed evidence.
- Bind chat-activated CLI profiles to the reviewed executable hash. Recheck documented switches and obtain approval on each run of those profiles. Do not overwrite locally maintained profiles.
- On `openai-integration`, use the fork's Windows trial workflow for unsigned ZIP and offline installer prereleases.
