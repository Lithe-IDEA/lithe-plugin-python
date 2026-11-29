//! Python script and pytest actions from the live syntax tree.

use crate::run_targets;

use lithe_plugin_sdk::{
    Backend, BackendHandle, Cancellation, Context, FunctionError, Subscription, WorkspaceContext,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const COLLECT: &str = "python.collectActions";
const INVOKE: &str = "python.runAction";
const RERUN: &str = "python.rerun";

pub struct Runs {
    handle: BackendHandle,
    stop: Cancellation,
    worker: Mutex<Option<JoinHandle<()>>>,
    bindings: Mutex<HashMap<String, (u64, Subscription)>>,
}

// The desktop presents its translated editor-action failure; no plugin UI text is returned.
fn invalid() -> FunctionError {
    FunctionError::internal("python.run.invalidTarget")
}

fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn collect(params: Value, context: &Context) -> Result<Value, FunctionError> {
    context.check_cancelled()?;
    let path = params["document"]["path"]
        .as_str()
        .filter(|path| safe_path(path))
        .ok_or_else(invalid)?;
    let source = params["text"].as_str().ok_or_else(invalid)?;
    let actions: Vec<_> = run_targets::discover(path, source).iter().take(1000).enumerate().map(|(index, target)| {
        json!({"id": format!("python-{index}"), "title": target.name.chars().take(200).collect::<String>(),
            "icon": match target.kind {"script" => "run", "all" => "run-all", _ => "test"},
            "range": {"start": {"line": target.line, "column": 1}, "end": {"line": target.line, "column": 1}},
            "invoke": {"functionID": INVOKE, "params": {"path": path, "kind": target.kind, "name": target.name}}})
    }).collect();
    Ok(json!({"actions": actions}))
}

fn invoke(params: Value, context: &Context) -> Result<Value, FunctionError> {
    context.check_cancelled()?;
    let reference = context.workspace_context().ok_or_else(invalid)?;
    let host = context.host();
    let snapshot = host
        .documents()
        .get_snapshot(reference, json!({"documentID": params["documentID"]}))?;
    let data = &params["data"];
    if snapshot["document"]["version"] != params["expectedVersion"]
        || snapshot["document"]["path"] != data["path"]
    {
        return Err(invalid());
    }
    let path = data["path"]
        .as_str()
        .filter(|path| safe_path(path))
        .ok_or_else(invalid)?;
    let source = snapshot["text"].as_str().ok_or_else(invalid)?;
    let target = run_targets::discover(path, source)
        .into_iter()
        .find(|target| data["name"] == target.name && data["kind"] == target.kind)
        .ok_or_else(invalid)?;
    host.request("lithe/host/documents/save", json!({"context": reference.to_value(), "documentID": params["documentID"], "expectedVersion": params["expectedVersion"]}))?;
    context.check_cancelled()?;
    Ok(host.request("lithe/host/run/start", json!({"context": reference.to_value(), "label": target.name.chars().take(256).collect::<String>(),
        "process": {"executable": {"kind": "tool", "tool": "python"}, "arguments": run_targets::arguments(path, &target),
            "workingDirectory": ".", "environment": {}}, "rerun": {"function": RERUN, "data": data}}))?)
}

fn rerun(data: Value, context: &Context) -> Result<Value, FunctionError> {
    let reference = context.workspace_context().ok_or_else(invalid)?;
    let documents = context.host().documents().list(reference)?;
    let document = documents["documents"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|doc| doc["path"] == data["path"])
        .ok_or_else(invalid)?;
    invoke(
        json!({"documentID": document["documentID"], "expectedVersion": document["version"], "data": data}),
        context,
    )
}

impl Runs {
    pub fn register(backend: &mut Backend) -> Result<Arc<Self>, FunctionError> {
        let runs = Arc::new(Self {
            handle: backend.handle(),
            stop: Cancellation::new(),
            worker: Mutex::new(None),
            bindings: Mutex::new(HashMap::new()),
        });
        backend
            .function(COLLECT, collect)?
            .suppress_success_diagnostics(COLLECT)?;
        backend.function(INVOKE, invoke)?.function(RERUN, rerun)?;
        backend.on_initialize({
            let runs = Arc::clone(&runs);
            move |init| {
                if init.functions_version().is_some() {
                    runs.start_registration()?;
                }
                Ok(())
            }
        });
        backend.on_shutdown({
            let runs = Arc::clone(&runs);
            move || runs.close()
        });
        Ok(runs)
    }

    /// The SDK holds its initialization state through the response. The one
    /// startup worker waits for that boundary, with a deadline and cancellation.
    fn start_registration(self: &Arc<Self>) -> Result<(), FunctionError> {
        let runs = Arc::clone(self);
        let worker = thread::Builder::new()
            .name("python-run-actions".into())
            .spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(10);
                while !runs.handle.host().negotiated() {
                    if runs.stop.wait_timeout(Duration::from_millis(10)) {
                        return;
                    }
                    if Instant::now() >= deadline {
                        let _ = runs.handle.diagnostics().degraded(
                            "notification",
                            "python.run.registrationFailed",
                            Some(1),
                        );
                        return;
                    }
                }
                runs.sync_reporting();
            })
            .map_err(|_| FunctionError::internal("python.run.registrationUnavailable"))?;
        *self.worker.lock().unwrap() = Some(worker);
        Ok(())
    }

    pub fn sync_reporting(&self) {
        if self.stop.is_cancelled() {
            return;
        }
        if let Err(error) = self.sync() {
            if !self.stop.is_cancelled() && error.code() != "plugin.host.contextExpired" {
                let _ = self.handle.diagnostics().degraded(
                    "notification",
                    "python.run.registrationFailed",
                    Some(1),
                );
            }
        }
    }

    fn sync(&self) -> Result<(), lithe_plugin_sdk::SdkError> {
        let host = self.handle.host().with_cancellation(&self.stop);
        if !host.supports("lithe/host/editor/registerActions")?
            || !host.supports("lithe/host/run/start")?
        {
            return Ok(());
        }
        let contexts = host.workspace().list_contexts()?;
        let mut bindings = self.bindings.lock().unwrap();
        let mut seen = HashSet::new();
        for context in contexts["contexts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|context| context["authority"]["kind"] == "local")
            .take(32)
        {
            let reference = WorkspaceContext::from_value(context)?;
            let id = reference.context_id().to_owned();
            seen.insert(id.clone());
            if bindings
                .get(&id)
                .is_some_and(|(generation, _)| *generation == reference.generation())
            {
                continue;
            }
            if let Some((_, old)) = bindings.remove(&id) {
                old.dispose()?;
            }
            let subscription = host.editor().register_actions(
                &reference,
                json!({
                    "id": "pythonRunActions", "function": COLLECT,
                    "selector": {"fileExtensions": ["py", "pyw"], "fileNames": []}
                }),
            )?;
            bindings.insert(id, (reference.generation(), subscription));
        }
        let gone: Vec<_> = bindings
            .keys()
            .filter(|id| !seen.contains(*id))
            .cloned()
            .collect();
        for id in gone {
            if let Some((_, old)) = bindings.remove(&id) {
                old.dispose()?;
            }
        }
        Ok(())
    }

    fn close(&self) {
        self.stop.cancel();
        if let Some(worker) = self.worker.lock().unwrap().take() {
            // Cancelling also ends any outstanding SDK host request.
            if worker.join().is_err() {
                let _ = self.handle.diagnostics().degraded(
                    "shutdown",
                    "python.run.registrationFailed",
                    Some(1),
                );
            }
        }
        // The host withdraws all session bindings atomically at shutdown.
        self.bindings.lock().unwrap().clear();
    }
}
