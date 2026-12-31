<p align="center">
  <img src="src-tauri/icons/icon.png" alt="Omni icon" width="96" />
</p>

<h1 align="center">Omni Desktop</h1>

<p align="center">
  A Windows desktop health and lifestyle suite built with Tauri 2, React 19, and TypeScript.
</p>

Omni Desktop packages the Omni health tracker as a native Windows application. It runs offline, keeps data on the local machine, and syncs with Omni Mobile over the local network. The interface covers a daily health dashboard, a 3D human atlas, organ and lifestyle trackers, an AI assistant with local tools, and clinical report exports.

## Screenshots

All screenshots were captured from the built Windows release executable.

<table>
  <tr>
    <td align="center"><img src="docs/screenshots/desktop-home.png" width="420" alt="Desktop dashboard" /><br />Dashboard</td>
    <td align="center"><img src="docs/screenshots/desktop-body.png" width="420" alt="3D human atlas" /><br />3D human atlas</td>
  </tr>
  <tr>
    <td align="center"><img src="docs/screenshots/desktop-ai.png" width="420" alt="AI assistant" /><br />AI assistant</td>
    <td align="center"><img src="docs/screenshots/desktop-quick-log.png" width="420" alt="Quick Log HUD" /><br />Quick Log HUD</td>
  </tr>
  <tr>
    <td align="center"><img src="docs/screenshots/desktop-lifestyle.png" width="420" alt="Lifestyle hub" /><br />Lifestyle hub</td>
    <td align="center"><img src="docs/screenshots/desktop-command-palette.png" width="420" alt="Command palette" /><br />Command palette</td>
  </tr>
</table>

## Features

- **Unified dashboard.** Health score, focus profiles, organ status, and quick stats driven by the local data store.
- **3D human atlas.** Interactive anatomy with surface, muscular, skeletal, and organ layers, plus 20 organ trackers. The model uses BodyParts3D data from DBCLS, licensed under CC BY 4.0.
- **Lifestyle and medical hubs.** Habits, caffeine, sleep, activity, glucose, blood pressure, medications, appointments, labs, and the other trackers from the mobile app.
- **AI assistant.** Chat with OpenAI, Anthropic, or Google models. Tool actions cover data logging, report generation, the Omni CLI, and an MCP server bridge for external clients.
- **Quick Log HUD.** Keyboard commands such as `w 500`, `bp 120 80`, `glu 95`, `slp 7.5 88`, and `med iron`. Open it with `Ctrl+Shift+O`.
- **Command palette.** Search screens and actions with `Ctrl+K`.
- **Theme Studio.** Light, dark, and custom accents applied across the interface.
- **LAN sync.** A local HTTP sync server on port 40410 pairs with Omni Mobile on the same network. Encrypted `.omnivault` files handle manual transfer.
- **Clinical reports.** Doctor dossiers and clinical exports with localized labels and right-to-left support.
- **Eight languages.** English, Persian, Arabic, German, Turkish, Chinese, Japanese, and Korean, with right-to-left layout for Persian and Arabic.

## Requirements

- Node.js 20 or newer
- Rust toolchain and Cargo
- Tauri CLI 2 (`cargo install tauri-cli --version "^2"`)
- WebView2 runtime on Windows 10 and 11 (installed by default)
- Linux needs WebKitGTK and the Tauri system packages; macOS needs Xcode command line tools

## Getting started

```bash
npm install

# Frontend only in the browser
npm run dev

# Desktop app with hot reload
cargo tauri dev
```

The frontend dev server runs at `http://localhost:3000`. The desktop shell loads the same app inside WebView2.

Copy `.env.example` to `.env.local` if you use an environment based AI key during development. Keys can also be set in the app settings.

## Build

```bash
cargo tauri build
```

Build outputs are written under `src-tauri/target/release/bundle/`. Supported installers vary by host:

- Windows: MSI and NSIS
- Linux: AppImage, DEB, and RPM
- macOS: DMG

Pushing a `v*` tag builds these installers on Windows, Linux, and macOS runners and attaches them to a GitHub release.

## Scripts

| Command | Purpose |
| --- | --- |
| `npm run dev` | Start the Vite dev server |
| `npm run build` | Build the frontend into `dist/` |
| `npm run preview` | Preview the production frontend build |
| `npm run lint` | Type check with `tsc --noEmit` |
| `npm run test:ai-tools` | Run AI tool loop tests for all providers, CLI, and MCP |

## Project structure

```
src/
  components/              Dashboard, trackers, hubs, dialogs
  components/ai/           AI assistant, providers, tool bridge
  components/bodymap/      3D atlas and model loaders
  components/smart/        Synergy and smart tool panels
  locales/                 Translations for eight languages
  theme/                   Theme engine and tokens
  utils/                   Storage, sync, reports, MCP, data store
  workers/                 Background workers
src-tauri/
  src/                     Rust commands, LAN sync server, MCP server
  omni_core/               Shared Rust core crate
  capabilities/            Tauri permissions
  tauri.conf.json          Window, bundle, and build configuration
  icons/                   Application icons
scripts/
  test-ai-tool-loops.ts    Provider and tool loop checks
docs/screenshots/          README screenshots
```

## Data and privacy

- Health data is stored locally. Nothing leaves the machine unless the user enables LAN sync, exports a vault, or calls an AI provider.
- AI keys are stored in local settings. There is no Omni account or backend service.
- LAN sync listens on the local network only and is started by the user.

## Contributing

Read [CONTRIBUTING.md](CONTRIBUTING.md) before you open a pull request. Security issues go through [SECURITY.md](SECURITY.md), not public issues.

## License

MIT. See [LICENSE](LICENSE).
