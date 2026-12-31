# Contributing to Omni Desktop

Read this guide before you open a pull request. It covers setup, code style, and the review flow.

## Code of conduct

All contributors follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Setup

1. Install Node.js 20 or newer and the Rust toolchain.
2. Install the Tauri CLI:

```bash
cargo install tauri-cli --version "^2"
```

3. Install dependencies:

```bash
npm install
```

4. Start the desktop app:

```bash
cargo tauri dev
```

## Branch naming

Use a short prefix that describes the change:

- `feature/add-tracker`
- `fix/sync-pairing`
- `docs/update-readme`
- `refactor/data-store`

## Commit messages

Use the `type: summary` form. Keep the summary in the imperative mood.

```
fix: keep LAN sync server alive after sleep

Restart the local sync listener when the network interface changes so
mobile devices can reconnect without restarting the app.
```

Common types are `feat`, `fix`, `docs`, `style`, `refactor`, `test`, and `chore`.

## Code style

- Run `npm run lint` and `npm run build` before you commit.
- Keep TypeScript strict and avoid `any` where a real type works.
- Use the existing store helpers in `src/utils/` for persisted data.
- Add every new translation key to all eight locale files in `src/locales/`.
- Keep Rust commands in `src-tauri/src/` and expose only the permissions needed in `src-tauri/capabilities/`.

## Checks

```bash
npm run lint
npm run build
npm run test:ai-tools
```

Report which checks you ran and which platform you used in the pull request.

## Pull requests

Include these items in the description:

- What the change does and why
- A short list of the main edits
- Screenshots for visible interface changes
- Test steps and the platform used
- Linked issues, when they exist

CI runs the checks on every pull request. Review feedback should be addressed in the same branch.

## Reporting issues

Use the GitHub issue forms. A bug report should include the Windows or OS version, Omni version, reproduction steps, expected behavior, and actual behavior. Security reports go through [SECURITY.md](SECURITY.md).
