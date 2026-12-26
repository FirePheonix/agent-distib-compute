import { FolderGit2, Plus, Trash2 } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { useDialogs } from "../components/dialogs";
import { PageHeader } from "../components/layout";
import { Button, Empty, Field, IconButton, Input, Modal, Switch } from "../components/ui";
import { workspaces as api } from "../lib/api";
import { ago } from "../lib/format";
import { navigate } from "../lib/router";
import { useStore } from "../lib/store";
import type { Workspace, WorkspaceChange } from "../lib/types";

export function Workspaces() {
  const { app, toast, fail } = useStore();
  const dlg = useDialogs();
  const [list, setList] = useState<(Workspace & { items: WorkspaceChange[] })[]>();
  const [adding, setAdding] = useState(false);
  const [busy, setBusy] = useState<string>();

  const load = useCallback(async () => {
    const all = await api.list();
    setList(await Promise.all(all.map(async (w) => ({ ...w, items: await api.changes(w.name).catch(() => []) }))));
  }, []);
  useEffect(() => {
    const go = () => { load().catch(() => { /* the next try gets it */ }); };
    go();
    const t = setInterval(go, 5000);
    return () => clearInterval(t);
  }, [load]);

  if (!app?.can_control) return null;
  const act = async (key: string, run: () => Promise<unknown>, done?: string) => {
    setBusy(key);
    try { await run(); if (done) toast(done); await load(); } catch (e) { fail(e); }
    setBusy(undefined);
  };
  const setAuto = (w: Workspace, on: boolean) => {
    const run = () => act(w.name, () => api.setAuto(w.name, on));
    if (!on) return void run();
    dlg.confirm({ title: `Apply changes to ${w.name} by themselves?`, text: "When a job succeeds, its changes go straight into the folder. If the same lines changed there, an agent combines both. You can undo each one. What is waiting now still waits for you.", ok: "Turn on", onOk: run });
  };
  const add = app.is_admin ? <Button variant="primary" onClick={() => setAdding(true)}><Plus size={13} />New workspace</Button> : undefined;
  return (
    <>
      <PageHeader crumbs={["Workspaces"]}>{add}</PageHeader>
      <div className="min-h-0 flex-1 overflow-auto">
        {list?.length === 0 && (
          <Empty icon={<FolderGit2 size={18} />} title="No workspaces yet" action={add}>
            Pick a folder with your projects. Agents on every device work on copies of it, and what they change comes back here.
          </Empty>
        )}
        {list?.map((w) => (
          <section key={w.name} className="border-b border-line">
            <div className="flex items-center gap-3 px-4 py-3">
              <div className="min-w-0 flex-1">
                <div className="font-medium">{w.name}</div>
                <div className="truncate text-xs text-faint">{w.path}{w.projects.length ? ` · ${w.projects.join(", ")}` : ""}</div>
                {w.missing && <div className="text-xs text-warn">The folder or its MITO.md is gone from the main computer.</div>}
              </div>
              <span className="text-xs text-muted">Apply by itself</span>
              <Switch label={`Apply changes to ${w.name} by themselves`} on={!!w.auto} disabled={busy !== undefined} onChange={(on) => setAuto(w, on)} />
              <IconButton label="Stop using as a workspace" onClick={() => dlg.confirm({ title: `Stop using ${w.name}?`, text: "The folder and its files stay as they are.", ok: "Stop using it", onOk: async () => { await api.remove(w.name); await load(); } })}><Trash2 size={14} /></IconButton>
            </div>
            {w.items.length === 0 && <p className="px-4 pb-3 text-sm text-faint">No changes from your devices yet.</p>}
            {w.items.map((c) => (
              <div key={c.job_id} className="flex min-h-11 items-center gap-3 border-t border-line px-4 py-1 hover:bg-hover">
                <button type="button" className="min-w-0 flex-1 text-left" onClick={() => navigate("jobs", c.job_id)}>
                  <div className="truncate">{c.title}</div>
                  <div className="text-xs text-faint">
                    {[c.device, c.finished_ms ? ago(c.finished_ms) : "", `${c.changes.files} file${c.changes.files === 1 ? "" : "s"}`].filter(Boolean).join(" · ")} <span className="text-ok">+{c.changes.insertions}</span> <span className="text-bad">-{c.changes.deletions}</span>
                  </div>
                  {c.note && <div className={`text-xs ${c.closed ? "text-faint" : "text-warn"}`}>{c.note}</div>}
                </button>
                {c.applied_ms
                  ? <><span className="text-xs text-ok">Applied</span><Button disabled={busy !== undefined} onClick={() => act(c.job_id, () => api.undo(c.job_id), `Undone in ${w.name}`)}>Undo</Button></>
                  : <Button disabled={busy !== undefined} onClick={() => act(c.job_id, () => api.apply(c.job_id), `Applied to ${w.name}`)}>{c.closed ? "Apply anyway" : "Apply"}</Button>}
              </div>
            ))}
          </section>
        ))}
      </div>
      {adding && <NewWorkspace onClose={() => setAdding(false)} onDone={load} />}
    </>
  );
}

function NewWorkspace({ onClose, onDone }: { onClose: () => void; onDone: () => Promise<void> }) {
  const { toast, fail } = useStore();
  const [path, setPath] = useState("");
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    if (busy || !path.trim()) return;
    setBusy(true);
    try {
      // Explorer's "Copy as path" puts quotes around it.
      const { name } = await api.add(path.trim().replace(/^"|"$/g, ""));
      toast(`${name} is a workspace now`);
      onClose();
      await onDone();
    } catch (e) { fail(e); setBusy(false); }
  };
  return (
    <Modal title="New workspace" onClose={onClose} width={520}
      footer={<><Button onClick={onClose}>Cancel</Button><Button variant="primary" disabled={busy || !path.trim()} onClick={submit}>Create</Button></>}>
      <div className="space-y-3" onKeyDown={(e) => { if (e.key === "Enter") void submit(); }}>
        <Field label="Folder on the main computer"><Input autoFocus value={path} onChange={(e) => setPath(e.target.value)} placeholder="D:\projects" spellCheck={false} /></Field>
        <p className="text-xs text-faint">It can hold several projects. A MITO.md is added at its top for notes every agent reads first. Files the projects ignore stay on this computer, and so do .env files unless a project tracks them in git.</p>
      </div>
    </Modal>
  );
}
