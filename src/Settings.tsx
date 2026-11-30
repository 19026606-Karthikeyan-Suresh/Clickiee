import { invoke } from "@tauri-apps/api/core";
import { CalendarDays, Cpu, Keyboard, Link2, Settings2, ShieldCheck } from "lucide-react";
import { useEffect, useState, type FormEvent } from "react";
import { errorText } from "./types";

type Skill = { executable: string; keyword: string; instructions: string; calendar_id?: string };
type Server = { name: string; command?: string; args?: string[]; url?: string; gui?: boolean };
type Config = {
  scheduley_url: string; text_model: string; vision_model: string; time_zone: string;
  selection_hotkey: string; snip_hotkey: string; blocklist: string[]; skills: Skill[]; servers: Server[];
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
      catch { throw "Enter a valid JSON array for skills and MCP servers."; }
      await invoke("save_settings", { config: settings, token, disconnect });
      setToken("");
      await read();
      setMessage(disconnect ? "Disconnected from Scheduley." : "Settings saved.");
    } catch (error) { setMessage(errorText(error)); }
    finally { setPending(false); }
  }

  async function checkModels() {
    setModelMessage("Checking local Ollama…");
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
        <h2><CalendarDays size={18} /> Scheduley</h2>
        <p className="muted">Create a Clickiee app credential in Scheduley’s Connected Apps. Grant availability, event details, and write access per calendar.</p>
        <label className="field">API URL<input type="url" value={config.scheduley_url} placeholder="https://your-scheduley-api.example" onChange={e => set("scheduley_url", e.target.value)} /></label>
        <label className="field">App credential<input type="password" autoComplete="off" value={token} placeholder={paired ? "Saved in Windows Credential Manager" : "sch_…"} onChange={e => setToken(e.target.value)} /></label>
        {paired && <button type="button" className="text-button" disabled={pending} onClick={() => void save(null, true)}><Link2 size={14} /> Disconnect</button>}
      </section>
      <section className="card settings-card">
        <h2><Cpu size={18} /> Local Ollama</h2>
        <div className="two">
          <label className="field">Text model<input list="models" value={config.text_model} onChange={e => set("text_model", e.target.value)} /></label>
          <label className="field">Vision model<input list="models" value={config.vision_model} onChange={e => set("vision_model", e.target.value)} /></label>
        </div>
        <datalist id="models">{models.map(model => <option key={model} value={model} />)}</datalist>
        <button type="button" className="text-button" onClick={() => void checkModels()}>Check local models</button>
        {modelMessage && <p className="muted" role="status">{modelMessage}</p>}
      </section>
      <section className="card settings-card">
        <h2><Keyboard size={18} /> Shortcuts and time zone</h2>
        <div className="two">
          <label className="field">Capture selection<input value={config.selection_hotkey} onChange={e => set("selection_hotkey", e.target.value)} /></label>
          <label className="field">Snip region<input value={config.snip_hotkey} onChange={e => set("snip_hotkey", e.target.value)} /></label>
        </div>
        <label className="field">Calendar time zone<input value={config.time_zone} placeholder="Asia/Singapore" onChange={e => set("time_zone", e.target.value)} /></label>
      </section>
      <section className="card settings-card">
        <h2><ShieldCheck size={18} /> Capture rules</h2>
        <label className="field">Additional blocked terms, one per line
          <textarea rows={3} value={config.blocklist.join("\n")} onChange={e => set("blocklist", e.target.value.split("\n"))} />
        </label>
        <label className="field">App-aware skills
          <textarea rows={4} className="mono" spellCheck={false} value={skills} onChange={e => setSkills(e.target.value)} />
        </label>
        <p className="muted">Use a JSON array with executable, keyword, and instructions. Add calendar_id to prefer a specific calendar.</p>
      </section>
      <section className="card settings-card">
        <h2><Link2 size={18} /> MCP servers</h2>
        <label className="field">Server definitions
          <textarea rows={4} className="mono" spellCheck={false} value={servers} onChange={e => setServers(e.target.value)} />
        </label>
        <p className="muted">Set name and either command with args for stdio, or url with a loopback IP for HTTP or SSE. Set gui to true for a server that controls the mouse or keyboard.</p>
      </section>
      <footer className="settings-footer"><span role="status">{message}</span><button className="primary" disabled={pending}>{pending ? "Saving…" : "Save settings"}</button></footer>
    </form>}
  </main>;
}
