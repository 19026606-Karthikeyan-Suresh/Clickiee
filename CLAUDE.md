# Clickiee development rules

- Keep screen capture, Windows UI Automation, OCR, credentials, and network clients in Rust. Webviews use typed commands and receive scrubbed context only.
- Validate the foreground window before reading pixels or selections. Keep raw capture transient and require successful OCR masking for vision.
- Use Scheduley's connected-app API for calendars. Send event writes only after explicit approval. Preserve the operation ID and request body across retries.
- Use local Ollama for model inference. Keep MCP commands confined to explicitly configured servers and the exact plan approved by the user.
- Verify changes with the frontend build, Rust tests, and the disposable Scheduley contract test when calendar behavior changes.
