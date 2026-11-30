import { invoke } from "@tauri-apps/api/core";
import { CalendarDays, Cpu, Keyboard, Link2, MousePointer2, Settings2, ShieldCheck } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import { errorText } from "../ipc/types";

type Skill = { executable: string; keyword: string; instructions: string; calendar_id?: string };
type Server = { name: string; command?: string; args?: string[]; url?: string; gui?: boolean };
type Config = {
  scheduley_url: string; text_model: string; vision_model: string; time_zone: string;
  selection_hotkey: string; snip_hotkey: string; blocklist: string[]; skills: Skill[]; servers: Server[];
  peek_enabled: boolean; peek_delay_ms: number; snap_on_double_click: boolean;
};

export function SettingsView() {
  const [config, setConfig] = useState<Config | null>(null);
  const [paired, setPaired] = useState(false);
  const [token, setToken] = useState("");
  const [skills, setSkills] = useState("");
  const [servers, setServers] = useState("");
  const [models, setModels] = useState<string[]>([]);
  const [message, setMessage] = useState("");
  const [modelMessage, setModelMessage] = useState("");
  const [pending, setPending] = useState(false);

  async function read() {
    const [config, paired] = await invoke<[Config, boolean]>("read_settings");
    setConfig(config);
    setPaired(paired);
    setSkills(JSON.stringify(config.skills, null, 2));
    setServers(JSON.stringify(config.servers, null, 2));
  }
  useEffect(() => { void read().catch(error => setMessage(errorText(error))); }, []);

  function set<K extends keyof Config>(key: K, value: Config[K]) {
    setConfig(current => current && { ...current, [key]: value });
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
      setModelMessage(models.length ? models.join(", ") : "Ollama is available. No models are installed.");
    } catch (error) { setModelMessage(errorText(error)); }
  }

  return <main className="settings-view">
    <header className="settings-header"><Settings2 size={23} /><h1>Settings</h1></header>
    {!config ? <p className="message">{message || "Loading settings…"}</p> : <form onSubmit={save}>
      <section className="card settings-card">
        <h2><MousePointer2 size={18} /> Clickiee cursor</h2>
        <p className="muted">Turn the cursor on or off with <kbd>Alt</kbd> <kbd>Shift</kbd> <kbd>X</kbd>. It starts off each time Clickiee opens.</p>
        <label className="check"><input type="checkbox" checked={config.peek_enabled} onChange={e => set("peek_enabled", e.target.checked)} /> Show suggestions when I rest the pointer on text</label>
        <label className="field">Wait before suggesting ({(config.peek_delay_ms / 1000).toFixed(1)} s)
          <input type="range" min={250} max={2000} step={50} value={config.peek_delay_ms} disabled={!config.peek_enabled}
            onChange={e => set("peek_delay_ms", Number(e.target.value))} />
        </label>
        <label className="check"><input type="checkbox" checked={config.snap_on_double_click} onChange={e => set("snap_on_double_click", e.target.checked)} /> Double-click empty space to select an area</label>
      </section>
      <section className="card settings-card">
        <h2><CalendarDays size={18} /> Scheduley</h2>
        <p className="muted">Create a Clickiee app credential in Scheduley’s Connected Apps. Grant availability, event details, and write access per calendar.</p>
        <label className="field">API URL<input type="url" value={config.scheduley_url} placeholder="https://your-scheduley-api.example" onChange={e => set("scheduley_url", e.target.value)} /></label>
        <label className="field">App credential<input type="password" autoComplete="off" value={token} placeholder={paired ? "Saved in Windows Credential Manager" : "sch_…"} onChange={e => setToken(e.target.value)} /></label>
        {paired && <button type="button" className="text-button" disabled={pending} onClick={() => void save(null, true)}><Link2 size={14} /> Disconnect</button>}
      </section>
      <section className="card settings-card">
        <h2><Cpu size={18} /> Local AI (Ollama)</h2>
        <div className="two">
          <label className="field">Text model<input list="models" value={config.text_model} onChange={e => set("text_model", e.target.value)} /></label>
          <label className="field">Vision model<input list="models" value={config.vision_model} onChange={e => set("vision_model", e.target.value)} /></label>
        </div>
        <datalist id="models">{models.map(model => <option key={model} value={model} />)}</datalist>
        <button type="button" className="text-button" onClick={() => void checkModels()}>Find installed models</button>
        {modelMessage && <p className="muted" role="status">{modelMessage}</p>}
      </section>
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
      <footer className="settings-footer"><span role="status">{message}</span><button className="primary" disabled={pending}>{pending ? "Saving…" : "Save settings"}</button></footer>
    </form>}
  </main>;
}
