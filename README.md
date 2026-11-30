# co-canvas

https://github.com/user-attachments/assets/1b327d1e-cb6c-4046-8974-fd381b86d39a

A live whiteboard your AI agent and you share — the agent draws, you edit, both on the same board, running on your machine.

co-canvas gives you and an MCP agent a shared Excalidraw board. Open a board in the desktop app, let the agent draw, and edit it together. The hub and your boards run locally under `~/.co-canvas`.

## Install

Download the macOS DMG for your Mac's architecture from the release, open it, and drag Co-canvas to your Applications folder. Open the app to see your boards. Node, Bun and administrator privileges are not required. Existing boards in `~/.co-canvas` remain available.

Open Settings from the menu bar icon to inspect and configure supported MCP clients. Restart the client after changing its configuration. The settings show the configuration path and instructions if automatic installation is unavailable.

The availability setting controls the shared service:

- **On demand** starts the service when a client connects and stops it 60 seconds after the last client disconnects.
- **App only** keeps the service while the app is connected.
- **Always** starts the service at login for the current user.

Closing the window hides it in the menu bar. Quit stops the current service; a new app or MCP session can start it again. To update, quit the app and replace it with the new bundle. To remove it, switch availability away from Always, quit, and delete the app; your boards remain in `~/.co-canvas`.

## How to use

Ask your agent to open a board, then work on it together:

1. Open the overview in the app, or ask the agent to call `create_room` or `open_room`.
2. The agent draws with `add_elements`, `update_elements` and `delete_elements` — everything it draws appears in the app live, no reload.
3. You edit the board by hand: move things, redraw, annotate.
4. The agent calls `describe_scene` to read the board back — including your edits — and keeps going. (`list_rooms` shows what boards are already open.)

## Development

This repo is a pnpm monorepo.

```bash
pnpm install    # install dependencies
pnpm build      # build the web app, MCP bridge, hub and CLI
pnpm check      # biome + typecheck + unit tests
pnpm test:e2e   # browser end-to-end tests
```

On macOS, stage the matching desktop payloads with `pnpm desktop:stage aarch64-apple-darwin` or `pnpm desktop:stage x86_64-apple-darwin`, then run `pnpm --dir apps/tauri exec tauri build --target <target>` with the same target. Building requires Bun and the matching Rust target. Production distribution additionally requires Apple signing and notarization.

Do not publish a release draft manually while the release workflow is running. GitHub does not atomically lock a draft during asset uploads.

If asset publication fails, rerun only the failed publish job within seven days so it reuses the verified artifacts. A full workflow rerun can produce different signed files and stops when an existing asset does not match.

## License

MIT © Evgenii Podivilov
