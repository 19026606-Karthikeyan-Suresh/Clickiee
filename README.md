# Clickiee

Clickiee is a Windows tray assistant for calendar previews, screen guidance, and rewriting selected text. Scheduley is the calendar source of truth. Ollama runs model inference on this computer.

## Run

Install Node.js, the Rust MSVC toolchain, Microsoft C++ Build Tools, WebView2, and Ollama. Run these commands in the Clickiee directory:

```powershell
npm ci
npm run tauri dev
```

Start Ollama locally with cloud features disabled and install the default models, or select other installed local models in Clickiee Settings.

```powershell
$env:OLLAMA_NO_CLOUD = "1"
ollama serve
```

With Ollama running, pull `qwen2.5:7b` and `qwen2.5vl:7b` if you want to use the defaults. Use `npm run tauri build` to build the Windows installer.

## Connect Scheduley

Create a Clickiee credential in Scheduley’s Connected Apps. Choose each calendar to share and grant availability, event details, or write access. Enter the Scheduley API URL and the app credential in Clickiee Settings. Clickiee stores the credential in Windows Credential Manager.

Choose **Schedule** in the command bar to enter an event manually, or capture selected text or a screen region to extract proposals. Review the target calendar and event times before selecting **Add Selected**. **Unknown** means Scheduley could not confirm availability across every shared calendar. **Undo** is available for four seconds after the save results appear.

The production Scheduley adapter currently serves Google Calendar. Hosted Scheduley uses HTTPS. The local demo can use loopback HTTP.

## Windows entry points

Cursor mode starts off each time Clickiee launches. Turn it on or off from the tray or with **Alt+Shift+X**. Once enabled, pause over a control or click normally to see a suggestion. Click the hint or press **Alt+Shift+C** to open the panel beside the original pointer location. **Esc** dismisses the hint or panel, or requests cancellation of a running tool.

**Review event** opens an editable Scheduley preview. **Rewrite** opens rewrite controls for the selected text. **Activate** shows the target app and control for approval. If the control changes, reopen the panel at the target. Clickiee restores the configured Windows cursor scheme when cursor mode ends.

| Action | URI | CLI | Default hotkey |
| --- | --- | --- | --- |
| Capture selection | `desktopai://capture-selection` | `--mode=selection` | Alt+Shift+Space |
| Snip region | `desktopai://snip` | `--mode=snip` | Alt+Shift+S |
| Guide | `desktopai://guide` | `--mode=guide` | |
| Command bar | `desktopai://palette` | `--mode=palette` | |

A region snip can span monitors when the foreground window spans them. Clickiee clips the image to that window so background apps stay out of the capture. If the browser address or OCR cannot be checked, Clickiee pauses the affected capture.

In Settings, define MCP servers as a JSON array with a name and either an executable and arguments or a loopback HTTP URL. Agent actions run after **Approve & Run**. **Esc** stops a running plan. If a server controls the GUI, set its `gui` flag to `true` so moving the mouse also requests cancellation. Servers determine how to handle an action already in progress.

## Verification

```powershell
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
python scripts/test_scheduley.py C:\dev\Scheduley
```

The contract test uses Scheduley’s Python cloud dependencies and a disposable demo database. Pass `--site-packages` if the packages live in a separate environment.
