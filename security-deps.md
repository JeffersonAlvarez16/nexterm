# NexTerm dependency/config/secrets security review

Scope: read-only review of dependency manifests/locks, Tauri config/capabilities, GitHub workflows, and hardcoded-secret indicators in `/Users/desarrollo/Documents/Proyectos/Propios/vpn`.

Context notes:
- Requested `plan.md` and `progress.md` were not present at the repository root (`ENOENT`).
- `pnpm audit --prod` completed with: `No known vulnerabilities found`.
- `cargo audit` is not installed in this environment (`error: no such command: audit`), so Rust advisory status was not verified locally.
- No `.env*`, `*secret*`, or `*key*` files were found outside ignored dependency/git paths with the reviewed read-only search.

## Findings

### Medium — Release workflow installs frontend dependencies without lockfile enforcement

**Evidence**
- A lockfile exists: `pnpm-lock.yaml`.
- CI correctly enforces it with `pnpm install --frozen-lockfile` in `.github/workflows/ci.yml:45-46`.
- Release does not: `.github/workflows/release.yml:106-107` runs plain `pnpm install`.
- The release workflow signs/publishes artifacts using updater signing secrets at `.github/workflows/release.yml:112-120` and publishes immediately with `releaseDraft: false` at `.github/workflows/release.yml:139`.

**Risk**
Release builds are the highest-sensitivity build path because they consume `TAURI_SIGNING_PRIVATE_KEY` and publish update artifacts. A non-frozen install can drift from the reviewed lockfile if manifests and lockfile diverge, reducing release reproducibility and increasing supply-chain risk.

**Recommended fix**
Change release install to:

```yaml
- name: Install frontend dependencies
  run: pnpm install --frozen-lockfile
```

Also run the frontend verification used by CI (`pnpm exec tsc --noEmit` and `pnpm test`) before signing/publishing.

---

### Medium — Tauri shell plugin appears enabled but unused by the frontend

**Evidence**
- `@tauri-apps/plugin-shell` is a runtime dependency in `package.json:23`.
- Rust registers the plugin in `src-tauri/src/lib.rs:125-129`.
- The default capability grants `shell:default` in `src-tauri/capabilities/default.json:6-17`.
- Source import search found no frontend import of `@tauri-apps/plugin-shell`; only dialog/fs/process/updater imports were found under `src/`.
- Local OS-open behavior is implemented through Rust commands/std process/open crate in `src-tauri/src/commands/sftp.rs:33-83`, `src-tauri/src/commands/sftp.rs:802-826`, and `src-tauri/src/commands/sftp.rs:916-930`, not through the JS shell plugin.

**Risk**
If the frontend does not need shell IPC, keeping the plugin and `shell:default` capability unnecessarily expands the webview-to-native attack surface. This matters for a desktop app that handles SSH credentials and opens remote files locally.

**Recommended fix**
Remove `@tauri-apps/plugin-shell` from `package.json`, remove `tauri-plugin-shell` from `src-tauri/Cargo.toml:18-20`, remove `.plugin(tauri_plugin_shell::init())` from `src-tauri/src/lib.rs:126-129`, and remove `shell:default` from `src-tauri/capabilities/default.json:13-17`. If a shell feature is needed later, re-add the narrowest explicit shell permissions only for the required commands/sidecars.

---

### Low — Release workflow can be manually dispatched and publishes non-draft releases

**Evidence**
- `.github/workflows/release.yml:38-42` allows both tag pushes and `workflow_dispatch`.
- It grants `contents: write` at `.github/workflows/release.yml:44-45`.
- The Tauri action uses `tagName: ${{ github.ref_name }}` at `.github/workflows/release.yml:119` and publishes non-draft releases at `.github/workflows/release.yml:139-140`.

**Risk**
Manual dispatch is useful, but combined with write permissions, signing secrets, and immediate publication it increases the blast radius of an accidental or unauthorized manual run by a user with workflow-run permissions.

**Recommended fix**
Keep tag-push release as the default path. For manual release, add a protected GitHub Environment with required reviewers, require an explicit version input matching `^v\d+\.\d+\.\d+`, and publish as draft first unless an explicit reviewed promotion step is used.

---

### Low — GitHub Actions are tag-pinned, not commit-SHA pinned

**Evidence**
- CI uses actions by tags: `.github/workflows/ci.yml:32`, `:35`, `:40`, `:64`, `:69`.
- Release uses actions by tags: `.github/workflows/release.yml:70`, `:73`, `:78`, `:83`, `:88`, `:113`.

**Risk**
Tag-pinned actions are common but mutable compared with full commit SHA pinning. This is more relevant in the release workflow because it accesses signing secrets and publishes artifacts.

**Recommended fix**
Pin third-party GitHub Actions to audited commit SHAs, especially in `.github/workflows/release.yml`, and use Dependabot/Renovate to update action SHAs intentionally.

## Positive observations

- `pnpm audit --prod` reported no known production npm vulnerabilities.
- No hardcoded production secrets were found in reviewed source/config searches. The updater public key in `src-tauri/tauri.conf.json:42-47` is public material, not a secret.
- The Tauri CSP is explicit and does not allow remote scripts: `script-src 'self'` in `src-tauri/tauri.conf.json:25-27`. `style-src 'unsafe-inline'` is present, but this is common for app styling and is less severe than allowing inline scripts.
- Updater endpoints are restricted to GitHub release hosts in CSP/connect-src and updater config: `src-tauri/tauri.conf.json:25-27` and `:42-47`.
- CI uses least-privilege read-only repository permissions in `.github/workflows/ci.yml:24-25`.
- The credential vault dependencies/config show appropriate primitives: AES-GCM, Argon2id, random salt/nonce generation, persisted KDF params, and zeroization in `src-tauri/Cargo.toml:46-68` and `src-tauri/src/vault.rs`.

## Follow-up recommendations

1. Add Rust advisory scanning to CI, e.g. `cargo install cargo-audit` plus `cargo audit`, or use `rustsec/audit-check`.
2. Add Dependabot/Renovate for npm, Cargo, and GitHub Actions.
3. Prefer exact or routinely updated dependency ranges for security-sensitive Tauri plugins and Rust crates; current manifests use broad semver ranges (`package.json:14-45`, `src-tauri/Cargo.toml:15-94`) while lockfiles provide the actual pinned state.
