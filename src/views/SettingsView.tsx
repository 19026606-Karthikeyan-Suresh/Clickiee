import { invoke } from "@tauri-apps/api/core";
import { Bell, CalendarDays, Cpu, Download, Globe, Keyboard, Link2, Mic, MousePointer2, Settings2, ShieldCheck, Sparkles } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import { CursorSwitch } from "../components/toggle/CursorSwitch";
import { OpenHotkeySwitch } from "../components/toggle/OpenHotkeySwitch";
import { useEvent } from "../ipc/events";
import { errorText, type Calendar, type LocalAiStatus, type Processor, type SiteProfile, type VoiceInfo, type VoiceStatus } from "../ipc/types";

type Skill = { executable: string; keyword: string; instructions: string; calendar_id?: string };
type Server = { name: string; command?: string; args?: string[]; url?: string; gui?: boolean };
type Practice = { enabled: boolean; sessions: number; minutes: number; day_start: string; day_end: string; buffer_hours: number };
const REMINDER_CHOICES: [number, string][] = [[10080, "1 week"], [1440, "1 day"], [180, "3 hours"], [60, "1 hour"]];
type Config = {
  scheduley_url: string; text_model: string; vision_model: string; time_zone: string;
  selection_hotkey: string; snip_hotkey: string; blocklist: string[]; skills: Skill[]; servers: Server[];
  peek_enabled: boolean; highlight_peek: boolean; peek_delay_ms: number; snap_on_double_click: boolean;
  keep_model_minutes: number; show_toggle: boolean; open_hotkey: boolean; toggle_position: [number, number] | null;
  auto_update: boolean; update_dir: string;
  sites: SiteProfile[]; deadline_reminders: number[]; practice: Practice;
  voice_enabled: boolean; voice_hotkey: string; voice_model: string; speak_answers: boolean; voice_name: string | null;
  ai_chats: string[]; prompt_drafts: string[]; prompt_nudge: boolean;
};
const VOICE_MODELS: [string, string][] = [["base.en", "English, more accurate"], ["tiny.en", "English, faster and smaller"]];

function megabytes(bytes: number) {
  return `${Math.round(bytes / 1_000_000)} MB`;
}

/** Voice questions: the switch, the key, the Whisper model and spoken replies. */
function VoiceSection({ config, set }: { config: Config; set: <K extends keyof Config>(key: K, value: Config[K]) => void }) {
  const [status, setStatus] = useState<VoiceStatus | null>(null);
  const [received, setReceived] = useState<number | null>(null);
  const [voices, setVoices] = useState<VoiceInfo[] | null>(null);
  const [note, setNote] = useState("");

  async function refresh(model = config.voice_model) {
    try { setStatus(await invoke<VoiceStatus>("voice_status", { model })); }
    catch (error) { setNote(errorText(error)); }
  }
  useEffect(() => { void refresh(); }, [config.voice_model]);
  useEffect(() => { void invoke<VoiceInfo[]>("voices").then(setVoices).catch(() => setVoices([])); }, []);
  useEvent("voice-model", progress => {
    if (progress.model === config.voice_model) setReceived(progress.received);
  });

  async function download() {
    setNote("");
    setReceived(0);
    try {
      await invoke("download_voice_model", { model: config.voice_model });
      setNote(config.voice_enabled ? "Voice model installed and checked." : "Voice model installed and checked. Turn on voice questions and save to use it.");
    } catch (error) { setNote(errorText(error)); }
    finally { setReceived(null); void refresh(); }
  }

  const downloading = received !== null || !!status?.downloading;
  const keys = config.voice_hotkey.split("+").map(key => key.trim()).filter(Boolean);
  return <section className="card settings-card">
    <h2><Mic size={18} /> Voice</h2>
    <label className="check"><input type="checkbox" checked={config.voice_enabled} onChange={e => set("voice_enabled", e.target.checked)} /> Ask out loud with a shortcut</label>
    <p className="muted">Press {keys.map((key, i) => <span key={i}><kbd>{key}</kbd>{i < keys.length - 1 ? " " : ""}</span>)} and ask about what’s on screen when Clickiee says to speak. It stops listening when you pause, or press the keys again or Stop. The microphone is on only while Clickiee is listening, never over private windows, and your voice is turned into text on this computer.</p>
    <div className="two">
      <label className="field">Shortcut<input value={config.voice_hotkey} onChange={e => set("voice_hotkey", e.target.value)} /></label>
      <label className="field">Speech model
        <select value={config.voice_model} onChange={e => set("voice_model", e.target.value)}>
          {VOICE_MODELS.map(([name, label]) => <option key={name} value={name}>{name} ({label})</option>)}
        </select>
      </label>
    </div>
    {status && !status.installed && <p className="muted">The {config.voice_model} model ({megabytes(status.size)}) needs a one-time download from Hugging Face. Clickiee checks the file before using it.</p>}
    {status?.installed && <p className="muted">{config.voice_model} is installed.{config.voice_enabled && !status.active ? " Save settings to turn on the shortcut." : ""}</p>}
    {status && !status.installed && <button type="button" className="text-button" disabled={downloading} onClick={() => void download()}>
      {downloading ? `Downloading… ${received !== null ? `${megabytes(received)} of ${megabytes(status.size)}` : ""}` : `Download ${config.voice_model}`}</button>}
    <label className="check"><input type="checkbox" checked={config.speak_answers} onChange={e => set("speak_answers", e.target.checked)} /> Read answers to voice questions aloud</label>
    <label className="field">Voice
      <select value={config.voice_name ?? ""} disabled={!config.speak_answers} onChange={e => set("voice_name", e.target.value || null)}>
        <option value="">Windows default</option>
        {voices?.map(voice => <option key={voice.id} value={voice.id}>{voice.name} ({voice.language})</option>)}
      </select>
    </label>
    <p className="muted">Press the shortcut again or <kbd>Esc</kbd> to stop reading. Spoken replies use the voices built into Windows and stay on this computer.</p>
    {note && <p className="muted" role="status">{note}</p>}
  </section>;
}
type UpdateStatus = { current: string; available: string | null; notes: string; folder: string; repository: string | null; message: string; enabled: boolean };

/** What Ollama's report says about one model, in words. */
function processorText(model: string, on: Processor): string {
  switch (on.kind) {
    case "gpu": return model + " is running on your GPU.";
    case "partial": return model + " is only " + on.gpu_percent + "% on your GPU, so answers are slower.";
    case "cpu": return model + " is running on the CPU, which is slow. Ollama didn't find a GPU it can use. Update your graphics driver, or choose a smaller model such as qwen3:4b.";
    case "not_loaded": return model + " isn't loaded right now.";
  }
}

/** A model picker listing installed models, keeping a configured one that is missing. */
function ModelSelect({ label, value, models, onChange }: { label: string; value: string; models: string[] | null; onChange: (value: string) => void }) {
  if (!models) return <label className="field">{label}<input value={value} onChange={e => onChange(e.target.value)} /></label>;
  const options = models.includes(value) ? models : [value, ...models];
  return <label className="field">{label}
    <select value={value} onChange={e => onChange(e.target.value)}>
      {options.map(model => <option key={model} value={model}>{model}{models.includes(model) ? "" : " (not installed)"}</option>)}
    </select>
  </label>;
}

export function SettingsView() {
  const [config, setConfig] = useState<Config | null>(null);
  const [paired, setPaired] = useState(false);
  const [token, setToken] = useState("");
  const [skills, setSkills] = useState("");
  const [servers, setServers] = useState("");
  const [models, setModels] = useState<string[] | null>(null);
  const [update, setUpdate] = useState<UpdateStatus | null>(null);
  const [checking, setChecking] = useState(false);
  const [message, setMessage] = useState("");
  const [modelMessage, setModelMessage] = useState("");
  const [gpu, setGpu] = useState<LocalAiStatus | null>(null);
  const [gpuMessage, setGpuMessage] = useState("");
  const [gpuChecking, setGpuChecking] = useState(false);
  const [pending, setPending] = useState(false);
  const [calendars, setCalendars] = useState<Calendar[] | null>(null);

  async function read() {
    const [config, paired] = await invoke<[Config, boolean]>("read_settings");
    setConfig(config);
    setPaired(paired);
    setSkills(JSON.stringify(config.skills, null, 2));
    setServers(JSON.stringify(config.servers, null, 2));
  }
  useEffect(() => {
    void read().catch(error => setMessage(errorText(error)));
    void checkModels();
    void checkGpu(false);
    void invoke<UpdateStatus>("update_status").then(setUpdate).catch(() => {});
    void invoke<{ calendars: Calendar[] }>("calendars").then(list => setCalendars(list.calendars.filter(calendar => calendar.writable))).catch(() => setCalendars(null));
  }, []);

  // The floating button's radial menu flips these settings directly; keep
  // the form in step so saving it later doesn't put the old values back.
  useEvent("quick-settings", quick => setConfig(current => current && { ...current, ...quick }));

  // A site remembered from the panel joins the form, so saving it keeps the site.
  useEvent("site-remembered", profile => setConfig(current => current && {
    ...current, sites: [...current.sites.filter(site => site.site !== profile.site), profile],
  }));

  function set<K extends keyof Config>(key: K, value: Config[K]) {
    setConfig(current => current && { ...current, [key]: value });
  }

  function setPractice<K extends keyof Practice>(key: K, value: Practice[K]) {
    setConfig(current => current && { ...current, practice: { ...current.practice, [key]: value } });
  }

  function toggleReminder(minutes: number, on: boolean) {
    setConfig(current => current && { ...current, deadline_reminders: on
      ? [...new Set([...current.deadline_reminders, minutes])] : current.deadline_reminders.filter(value => value !== minutes) });
  }

  function editSite(index: number, changes: Partial<SiteProfile>) {
    setConfig(current => current && { ...current, sites: current.sites.map((site, i) => i === index ? { ...site, ...changes } : site) });
  }

  async function save(event: FormEvent<HTMLFormElement> | null, disconnect = false) {
    event?.preventDefault();
    if (!config || pending) return;
    setPending(true);
    setMessage("");
    try {
      let settings: Config;
      try { settings = { ...config, skills: JSON.parse(skills), servers: JSON.parse(servers) }; }
      catch { throw "Per-app instructions and connected tools must each be a valid JSON array."; }
      await invoke("save_settings", { config: settings, token, disconnect });
      setToken("");
      await read();
      setMessage(disconnect ? "Disconnected from Scheduley." : "Settings saved.");
    } catch (error) { setMessage(errorText(error)); }
    finally { setPending(false); }
  }

  async function checkModels() {
    setModelMessage("Looking for Ollama on this computer…");
    try {
      const models = await invoke<string[]>("ollama_models");
      setModels(models);
      setModelMessage(models.length ? `${models.length} models installed.` : "Ollama is running, but no models are installed. Run “ollama pull qwen3:8b”.");
    } catch (error) { setModels(null); setModelMessage(errorText(error)); }
  }

  async function checkGpu(warm: boolean) {
    setGpuChecking(true);
    try { setGpu(await invoke<LocalAiStatus>("local_ai_status", { warm })); setGpuMessage(""); }
    catch (error) { setGpu(null); setGpuMessage(errorText(error)); }
    finally { setGpuChecking(false); }
  }

  async function checkUpdates() {
    setChecking(true);
    try { setUpdate(await invoke<UpdateStatus>("check_updates")); }
    catch (error) { setMessage(errorText(error)); }
    finally { setChecking(false); }
  }

  return <main className="settings-view">
    <header className="settings-header"><Settings2 size={23} /><h1>Settings</h1></header>
    {!config ? <p className="message">{message || "Loading settings…"}</p> : <form onSubmit={save}>
      <section className="card settings-card">
        <h2><MousePointer2 size={18} /> Clickiee cursor</h2>
        <CursorSwitch label="Use the Clickiee cursor now" />
        <p className="muted">Also on the floating paper-plane button, in the tray, and with <kbd>Alt</kbd> <kbd>Shift</kbd> <kbd>X</kbd>. It starts off each time Clickiee opens.</p>
        <OpenHotkeySwitch label="Alt+Shift+C opens the current suggestion" onError={setMessage} />
        <p className="muted"><kbd>Alt</kbd> <kbd>Shift</kbd> <kbd>C</kbd> opens the launcher menu when idle. With a suggestion or card showing, it opens the suggestion or focuses the card.</p>
        <label className="check"><input type="checkbox" checked={config.show_toggle} onChange={e => set("show_toggle", e.target.checked)} /> Show the floating cursor button (drag it anywhere)</label>
        <label className="check"><input type="checkbox" checked={config.peek_enabled} onChange={e => set("peek_enabled", e.target.checked)} /> Show suggestions when I rest the pointer on text</label>
        <label className="field">Wait before suggesting ({(config.peek_delay_ms / 1000).toFixed(1)} s)
          <input type="range" min={250} max={2000} step={50} value={config.peek_delay_ms} disabled={!config.peek_enabled}
            onChange={e => set("peek_delay_ms", Number(e.target.value))} />
        </label>
        <label className="check"><input type="checkbox" checked={config.highlight_peek} onChange={e => set("highlight_peek", e.target.checked)} /> Show suggestions when I highlight text</label>
        <label className="check"><input type="checkbox" checked={config.snap_on_double_click} onChange={e => set("snap_on_double_click", e.target.checked)} /> Double-click empty space to select an area</label>
      </section>
      <section className="card settings-card">
        <h2><Sparkles size={18} /> Prompts</h2>
        <p className="muted">Highlight a prompt you are writing in an AI chat app or site and <strong>Improve this prompt</strong> comes first. Clickiee asks a question or two, then rewrites it with Goal, Context, Requirements and Output sections.</p>
        <label className="check"><input type="checkbox" checked={config.prompt_nudge} onChange={e => set("prompt_nudge", e.target.checked)} /> Offer it when I pause typing in an AI chat box (while the Clickiee cursor is on)</label>
        <label className="field">More AI chat apps or sites, one per line (such as assistant.exe or chat.example.com)
          <textarea rows={2} spellCheck={false} value={config.ai_chats.join("\n")} onChange={e => set("ai_chats", e.target.value.split("\n"))} />
        </label>
        <label className="field">Apps or sites where I draft prompts, one per line (offered first when the text reads like a request)
          <textarea rows={3} spellCheck={false} value={config.prompt_drafts.join("\n")} onChange={e => set("prompt_drafts", e.target.value.split("\n"))} />
        </label>
      </section>
      <section className="card settings-card">
        <h2><CalendarDays size={18} /> Scheduley</h2>
        <p className="muted">Create a Clickiee app credential in Scheduley’s Connected Apps. Grant availability, event details, and write access per calendar. Share task lists with Read or Reschedule access to use Google Tasks in a review.</p>
        <label className="field">API URL<input type="url" value={config.scheduley_url} placeholder="https://your-scheduley-api.example" onChange={e => set("scheduley_url", e.target.value)} /></label>
        <label className="field">App credential<input type="password" autoComplete="off" value={token} placeholder={paired ? "Saved in Windows Credential Manager" : "sch_…"} onChange={e => setToken(e.target.value)} /></label>
        {paired && <button type="button" className="text-button" disabled={pending} onClick={() => void save(null, true)}><Link2 size={14} /> Disconnect</button>}
      </section>
      <section className="card settings-card">
        <h2><Bell size={18} /> Deadlines</h2>
        <fieldset className="plain">
          <legend className="muted">Remind me on this PC before an assignment is due</legend>
          {REMINDER_CHOICES.map(([minutes, label]) => <label className="check" key={minutes}>
            <input type="checkbox" checked={config.deadline_reminders.includes(minutes)} onChange={e => toggleReminder(minutes, e.target.checked)} /> {label}</label>)}
        </fieldset>
        <p className="muted">Scheduled reminders need the installed Clickiee app.</p>
        <label className="check"><input type="checkbox" checked={config.practice.enabled} onChange={e => setPractice("enabled", e.target.checked)} /> Suggest practice time before a deadline</label>
        <fieldset className="plain" disabled={!config.practice.enabled}>
          <div className="two">
            <label className="field">Sessions<input type="number" min={0} max={6} value={config.practice.sessions} onChange={e => setPractice("sessions", Number(e.target.value))} /></label>
            <label className="field">Minutes each<input type="number" min={15} max={240} step={15} value={config.practice.minutes} onChange={e => setPractice("minutes", Number(e.target.value))} /></label>
          </div>
          <div className="two">
            <label className="field">Earliest start<input type="time" value={config.practice.day_start} onChange={e => setPractice("day_start", e.target.value)} /></label>
            <label className="field">Latest end<input type="time" value={config.practice.day_end} onChange={e => setPractice("day_end", e.target.value)} /></label>
          </div>
          <label className="field">Finish practice at least this many hours before the deadline
            <input type="number" min={0} max={72} value={config.practice.buffer_hours} onChange={e => setPractice("buffer_hours", Number(e.target.value))} /></label>
        </fieldset>
        <p className="muted">Practice sessions are proposals in your free time. Nothing is saved until you add them.</p>
      </section>
      <section className="card settings-card">
        <h2><Globe size={18} /> Remembered sites</h2>
        {!config.sites.length && <p className="muted">Sites you choose to remember from an assignment’s “About this page” box appear here.</p>}
        {config.sites.map((site, index) => <div className="site-profile" key={site.site}>
          <strong>{site.site}</strong>
          <label className="field">Name<input value={site.name} maxLength={60} onChange={e => editSite(index, { name: e.target.value })} /></label>
          <label className="field">About<textarea rows={2} maxLength={500} value={site.about} onChange={e => editSite(index, { about: e.target.value })} /></label>
          <label className="field">Calendar
            {calendars ? <select value={site.calendar_id} onChange={e => editSite(index, { calendar_id: e.target.value })}>
              <option value="">Default</option>
              {site.calendar_id && !calendars.some(calendar => calendar.id === site.calendar_id) && <option value={site.calendar_id}>{site.calendar_id}</option>}
              {calendars.map(calendar => <option key={calendar.id} value={calendar.id}>{calendar.name}</option>)}
            </select> : <input value={site.calendar_id} placeholder="Default" onChange={e => editSite(index, { calendar_id: e.target.value })} />}
          </label>
          <button type="button" className="text-button" onClick={() => setConfig(current => current && { ...current, sites: current.sites.filter((_, i) => i !== index) })}>Remove</button>
        </div>)}
      </section>
      <section className="card settings-card">
        <h2><Cpu size={18} /> Local AI (Ollama)</h2>
        <div className="two">
          <ModelSelect label="Text model" value={config.text_model} models={models} onChange={value => set("text_model", value)} />
          <ModelSelect label="Vision model" value={config.vision_model} models={models} onChange={value => set("vision_model", value)} />
        </div>
        <p className="muted">If a chosen model isn't installed, Clickiee uses the best installed one instead.</p>
        <label className="field">Keep the model ready for
          <select value={config.keep_model_minutes} onChange={e => set("keep_model_minutes", Number(e.target.value))}>
            <option value={0}>Unload after each answer (slowest, frees memory)</option>
            <option value={5}>5 minutes</option>
            <option value={15}>15 minutes</option>
            <option value={60}>1 hour</option>
            <option value={240}>4 hours</option>
          </select>
        </label>
        <button type="button" className="text-button" onClick={() => void checkModels()}>Find installed models</button>
        {modelMessage && <p className="muted" role="status">{modelMessage}</p>}
        {gpu && <div role="status">
          <p className="muted">{processorText(gpu.text_model, gpu.text)}</p>
          {gpu.text.kind === "cpu" && <p className="muted">Ollama skips most integrated GPUs unless OLLAMA_IGPU_ENABLE=1 is set.</p>}
          {gpu.text.kind === "partial" && gpu.suggestion && <p className="muted">{gpu.suggestion} should fit.{" "}
            <button type="button" className="text-button" onClick={() => set("text_model", gpu.suggestion ?? "")}>Use it</button></p>}
          {gpu.vision.kind !== "not_loaded" && <p className="muted">{processorText(gpu.vision_model, gpu.vision)}</p>}
        </div>}
        {gpuMessage && <p className="muted" role="status">{gpuMessage}</p>}
        <button type="button" className="text-button" disabled={gpuChecking} onClick={() => void checkGpu(true)}>Check GPU</button>
      </section>
      <VoiceSection config={config} set={set} />
      <section className="card settings-card">
        <h2><Keyboard size={18} /> Shortcuts and time zone</h2>
        <div className="two">
          <label className="field">Use selected text<input value={config.selection_hotkey} onChange={e => set("selection_hotkey", e.target.value)} /></label>
          <label className="field">Select an area<input value={config.snip_hotkey} onChange={e => set("snip_hotkey", e.target.value)} /></label>
        </div>
        <label className="field">Calendar time zone<input value={config.time_zone} placeholder="Asia/Singapore" onChange={e => set("time_zone", e.target.value)} /></label>
      </section>
      <section className="card settings-card">
        <h2><ShieldCheck size={18} /> Privacy</h2>
        <label className="field">Never read windows whose title or address contains (one per line)
          <textarea rows={3} value={config.blocklist.join("\n")} onChange={e => set("blocklist", e.target.value.split("\n"))} />
        </label>
        <label className="field">Per-app instructions
          <textarea rows={4} className="mono" spellCheck={false} value={skills} onChange={e => setSkills(e.target.value)} />
        </label>
        <p className="muted">A JSON array of objects with executable, keyword and instructions. Add calendar_id to prefer a calendar for that app.</p>
      </section>
      <section className="card settings-card">
        <h2><Link2 size={18} /> Connected tools (MCP)</h2>
        <label className="field">Tool servers
          <textarea rows={4} className="mono" spellCheck={false} value={servers} onChange={e => setServers(e.target.value)} />
        </label>
        <p className="muted">A JSON array. Give each a name and either a command with args, or a url on 127.0.0.1. Set gui to true for tools that move the mouse or type, so moving the mouse stops them.</p>
      </section>
      <section className="card settings-card">
        <h2><Download size={18} /> Updates</h2>
        <p className="muted">{update ? <>Version {update.current}.{" "}
          {update.available ? <strong>Version {update.available} is available.</strong> : update.enabled && !update.message ? "Up to date." : ""}</> : "Checking…"}</p>
        <label className="check"><input type="checkbox" checked={config.auto_update} onChange={e => set("auto_update", e.target.checked)} /> Install updates automatically when Clickiee is idle</label>
        <label className="field">Update folder<input value={config.update_dir} placeholder={update?.repository ? `GitHub Releases · ${update.repository}` : update?.folder || "Release folder"} onChange={e => set("update_dir", e.target.value)} /></label>
        <p className="muted">Leave the folder empty to use this build’s default update source. Clickiee verifies the release signature before installing.</p>
        <button type="button" className="text-button" disabled={checking} onClick={() => void checkUpdates()}>{checking ? "Checking…" : update?.available ? `Install ${update.available} now` : "Check for updates"}</button>
        {update?.message && <p className="muted" role="status">{update.message}</p>}
      </section>
      <footer className="settings-footer"><span role="status">{message}</span><button className="primary" disabled={pending}>{pending ? "Saving…" : "Save settings"}</button></footer>
    </form>}
  </main>;
}
