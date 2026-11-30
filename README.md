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

Choose **Add to calendar** in the panel to enter an event yourself, or select text or an area that mentions a meeting. Check the calendar and times, then choose **Add to calendar**. **Can't tell** means Scheduley could not confirm availability on every shared calendar. **Undo** is available for four seconds after the results appear.

The production Scheduley adapter currently serves Google Calendar. Hosted Scheduley uses HTTPS. The local demo can use loopback HTTP.

## Using Clickiee

### Cursor mode

Cursor mode starts off each time Clickiee launches. Turn it on or off from the tray or with **Alt+Shift+X**. While it is on, the pointer becomes Clickiee's paper plane, and the original Windows cursor scheme comes back when it ends.

- **Hover to peek.** Rest the pointer on a word or short phrase in any app. A small bubble grows out of the pointer with suggestions in plain words, such as "Explain this in plain words", "Translate this into English", "Add "Lunch Friday" to my calendar" or "Press "Save" for me". Choose one to see the result on a card. Choose **Something else…** or press **Alt+Shift+C** to open the full panel.
- **Double-click empty space to select an area.** Double-clicking blank background, where there is no text or control, starts Snap Mode.

You can turn either gesture off, or change how long the pointer must rest, in **Settings → Clickiee cursor**.

### Snap Mode

Drag a rectangle over anything: text, images or parts of several apps, across monitors. Every window under the rectangle is privacy-checked first:

- Password managers and other blocked windows are blacked out.
- A browser whose address cannot be checked stops the capture.

The area is then read with Windows OCR, and secrets are hidden before anything reaches the local model.

To start Snap Mode without cursor mode, press **Alt+Shift+S** or choose **Select an area of the screen** from the tray.

### The card

When you release the rectangle, or pick a suggestion in the peek, a card grows out of the pointer and gently follows it. It stays inside the current monitor and pauses when you move toward it, so its buttons are easy to reach.

- Clickiee runs the best suggestion right away. Other suggestions sit at the bottom of the card.
- Nothing happens until you choose the main button: **Copy**, **Replace my text**, **Press it**, or **Review and add** (which opens the panel for calendar events, guides and tool plans).
- **Esc** or **Not now** dismisses the card.

### Hotkeys, deep links and command-line flags

| Action | URI | CLI | Default hotkey |
| --- | --- | --- | --- |
| Use my selected text | `desktopai://capture-selection` | `--mode=selection` | Alt+Shift+Space |
| Select an area | `desktopai://snip` | `--mode=snip` | Alt+Shift+S |
| Show me how | `desktopai://guide` | `--mode=guide` | |
| Ask Clickiee (command bar) | `desktopai://palette` | `--mode=palette` | |
| Turn cursor mode on or off | | | Alt+Shift+X |
| Open the panel from a peek, or focus the card | | | Alt+Shift+C |

**Esc** works everywhere. It cancels Snap Mode, closes the peek, card or panel, and stops running tools.

Clickiee follows the Windows **Animation effects** setting (`prefers-reduced-motion`). With it off, surfaces fade instead of growing, and the card jumps to its new position instead of gliding.

### Connected tools

In Settings, under **Connected tools (MCP)**, define tool servers as a JSON array. Give each one a name and either an executable with arguments or a loopback HTTP URL.

- Tool steps run only after you choose **Run these steps**.
- **Esc** stops a running plan.
- For a server that controls the mouse or keyboard, set its `gui` flag to `true` so that moving the mouse also stops it. Each server decides how to handle a step already in progress.

See [ARCHITECTURE.md](ARCHITECTURE.md) for the module layout and how to add new actions.

## Verification

```powershell
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
cargo test --locked --manifest-path src-tauri/Cargo.toml -- --ignored windows_ocr
python scripts/test_scheduley.py C:\dev\Scheduley
```

The OCR test needs an installed Windows OCR language pack. After editing `src/assets/paper-plane.svg`, run `node scripts/cursor-assets.mjs` to regenerate the Snap Mode cursor images. The Rust tests check that the system cursor still matches the SVG.

The contract test uses Scheduley’s Python cloud dependencies and a disposable demo database. Pass `--site-packages` if the packages live in a separate environment.
