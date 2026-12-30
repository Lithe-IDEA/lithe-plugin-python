//! Python script and pytest actions from the live syntax tree.

use crate::run_targets;

use lithe_plugin_sdk::{
    Backend, BackendHandle, Cancellation, Context, FunctionError, Subscription, WorkspaceContext,
};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const COLLECT: &str = "python.collectActions";
const INVOKE: &str = "python.runAction";
const RERUN: &str = "python.rerun";
const SETTING_ADD_CONTENT_ROOT: &str = "addContentRootToPythonPath";
const BUILD_SYSTEM_ID: &str = "python";
const RUN_CONFIG_TYPE: &str = "python";
const ENSURE_CONFIGURATION: &str = "lithe/host/run/ensureConfiguration";
const PYTHON_BUILD_MARKERS: [&str; 6] = [
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "requirements.txt",
    "environment.yml",
    "environment.yaml",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SettingEntry {
    generation: u64,
    revision: u64,
    add_content_root: bool,
}

pub struct Runs {
    handle: BackendHandle,
    stop: Cancellation,
    worker: Mutex<Option<JoinHandle<()>>>,
    bindings: Mutex<HashMap<String, (u64, Subscription)>>,
    settings: Mutex<HashMap<String, SettingEntry>>,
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

fn parse_add_content_root(payload: &Value) -> (u64, bool) {
    let revision = payload["revision"].as_u64().unwrap_or(0);
    let enabled = payload["values"][SETTING_ADD_CONTENT_ROOT]
        .as_bool()
        .unwrap_or(true);
    (revision, enabled)
}

fn update_setting_cache(
    cache: &mut HashMap<String, SettingEntry>,
    context_id: &str,
    generation: u64,
    revision: u64,
    add_content_root: bool,
) -> bool {
    if let Some(existing) = cache.get(context_id) {
        if generation < existing.generation
            || (generation == existing.generation && revision < existing.revision)
        {
            return false;
        }
    }
    cache.insert(
        context_id.to_owned(),
        SettingEntry {
            generation,
            revision,
            add_content_root,
        },
    );
    true
}

fn merge_pythonpath(root: &str, existing: Option<&str>) -> String {
    let sep = if cfg!(windows) { ';' } else { ':' };
    let mut parts = vec![root.to_owned()];
    if let Some(raw) = existing {
        for entry in raw.split(sep) {
            if !entry.is_empty() && !parts.iter().any(|item| item == entry) {
                parts.push(entry.to_owned());
            }
        }
    }
    parts.join(&sep.to_string())
}

fn workspace_root(host: &lithe_plugin_sdk::Host, reference: &WorkspaceContext) -> Option<String> {
    let ctx = host.workspace().get_context(reference).ok()?;
    if ctx["authority"]["kind"].as_str() != Some("local") {
        return None;
    }
    ctx["folders"]
        .as_array()?
        .first()?
        .get("path")?
        .as_str()
        .filter(|path| !path.is_empty())
        .map(ToOwned::to_owned)
}

fn has_python_build_marker(root: &str) -> bool {
    let dir = Path::new(root);
    PYTHON_BUILD_MARKERS
        .iter()
        .any(|marker| dir.join(marker).is_file())
}

fn script_configuration_name(path: &str) -> String {
    path.rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
        .chars()
        .take(128)
        .collect()
}

fn ensure_script_params(path: &str, add_content_root: bool) -> Value {
    json!({
        "buildSystemID": BUILD_SYSTEM_ID,
        "type": RUN_CONFIG_TYPE,
        "name": script_configuration_name(path),
        "cwd": ".",
        "values": {
            "targetKind": "script",
            "script": path,
            "addContentRootToPythonPath": add_content_root,
        },
        "matchFields": ["targetKind", "script"],
        "select": true,
        "start": "run",
    })
}

impl Runs {
    fn record_settings(&self, context_id: &str, generation: u64, payload: &Value) {
        let (revision, enabled) = parse_add_content_root(payload);
        let mut cache = self.settings.lock().unwrap();
        update_setting_cache(&mut cache, context_id, generation, revision, enabled);
    }

    fn handle_settings_changed(&self, payload: Value) {
        let Some(context_id) = payload["context"]["contextID"].as_str() else {
            return;
        };
        let Some(generation) = payload["context"]["generation"].as_u64() else {
            return;
        };
        self.record_settings(context_id, generation, &payload);
    }

    fn add_content_root_enabled(
        &self,
        host: &lithe_plugin_sdk::Host,
        reference: &WorkspaceContext,
    ) -> bool {
        {
            let cache = self.settings.lock().unwrap();
            if let Some(entry) = cache.get(reference.context_id()) {
                if entry.generation == reference.generation() {
                    return entry.add_content_root;
                }
            }
        }
        if host.supports("lithe/host/settings/watch").unwrap_or(false) {
            if let Ok(snapshot) = host.workspace().watch_settings(reference) {
                let (revision, enabled) = parse_add_content_root(&snapshot);
                let mut cache = self.settings.lock().unwrap();
                update_setting_cache(
                    &mut cache,
                    reference.context_id(),
                    reference.generation(),
                    revision,
                    enabled,
                );
                return enabled;
            }
        }
        true
    }

    fn run_environment_for(root: Option<&str>, add_content_root: bool) -> Value {
        if !add_content_root {
            return Value::Object(Map::new());
        }
        let Some(root) = root else {
            return Value::Object(Map::new());
        };
        let existing = std::env::var("PYTHONPATH").ok();
        let merged = merge_pythonpath(root, existing.as_deref());
        let mut env = Map::new();
        env.insert("PYTHONPATH".to_owned(), Value::String(merged));
        Value::Object(env)
    }

    fn invoke(&self, params: Value, context: &Context) -> Result<Value, FunctionError> {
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
        let root = workspace_root(host, reference);
        let add_content_root = self.add_content_root_enabled(host, reference);
        if target.kind == "script"
            && root.as_deref().is_some_and(has_python_build_marker)
            && host.supports(ENSURE_CONFIGURATION).unwrap_or(false)
        {
            match host
                .run()
                .ensure_configuration(reference, ensure_script_params(path, add_content_root))
            {
                Ok(result) => return Ok(result),
                Err(error) if error.code() == "plugin.host.unavailable" => {}
                Err(error) => return Err(error.into()),
            }
        }
        let environment = Self::run_environment_for(root.as_deref(), add_content_root);
        Ok(host.request("lithe/host/run/start", json!({"context": reference.to_value(), "label": target.name.chars().take(256).collect::<String>(),
            "process": {"executable": {"kind": "tool", "tool": "python"}, "arguments": run_targets::arguments(path, &target),
                "workingDirectory": ".", "environment": environment}, "rerun": {"function": RERUN, "data": data}}))?)
    }

    fn rerun(&self, data: Value, context: &Context) -> Result<Value, FunctionError> {
        let reference = context.workspace_context().ok_or_else(invalid)?;
        let documents = context.host().documents().list(reference)?;
        let document = documents["documents"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|doc| doc["path"] == data["path"])
            .ok_or_else(invalid)?;
        self.invoke(
            json!({"documentID": document["documentID"], "expectedVersion": document["version"], "data": data}),
            context,
        )
    }

    pub fn register(backend: &mut Backend) -> Result<Arc<Self>, FunctionError> {
        let runs = Arc::new(Self {
            handle: backend.handle(),
            stop: Cancellation::new(),
            worker: Mutex::new(None),
            bindings: Mutex::new(HashMap::new()),
            settings: Mutex::new(HashMap::new()),
        });
        backend
            .function(COLLECT, collect)?
            .suppress_success_diagnostics(COLLECT)?;
        backend
            .function(INVOKE, {
                let runs = Arc::clone(&runs);
                move |params, context| runs.invoke(params, context)
            })?
            .function(RERUN, {
                let runs = Arc::clone(&runs);
                move |data, context| runs.rerun(data, context)
            })?;
        backend.on_settings_changed({
            let runs = Arc::clone(&runs);
            move |payload| {
                runs.handle_settings_changed(payload);
                Ok(())
            }
        })?;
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
        let supports_settings_watch = host.supports("lithe/host/settings/watch")?;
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
            if supports_settings_watch {
                match host.workspace().watch_settings(&reference) {
                    Ok(snapshot) => {
                        self.record_settings(&id, reference.generation(), &snapshot);
                    }
                    Err(error)
                        if !self.stop.is_cancelled()
                            && error.code() != "plugin.host.contextExpired" =>
                    {
                        let _ = self.handle.diagnostics().degraded(
                            "notification",
                            "python.run.settingsWatchFailed",
                            Some(1),
                        );
                    }
                    Err(_) => {}
                }
            }
            bindings.insert(id, (reference.generation(), subscription));
        }
        let gone: Vec<_> = bindings
            .keys()
            .filter(|id| !seen.contains(*id))
            .cloned()
            .collect();
        for id in &gone {
            if let Some((_, old)) = bindings.remove(id) {
                old.dispose()?;
            }
        }
        if !gone.is_empty() {
            let mut settings = self.settings.lock().unwrap();
            for id in gone {
                settings.remove(&id);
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
        self.settings.lock().unwrap().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_pythonpath_prepends_and_deduplicates() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        assert_eq!(merge_pythonpath("/proj", None), "/proj");
        assert_eq!(merge_pythonpath("/proj", Some("")), "/proj");
        assert_eq!(
            merge_pythonpath(
                "/proj",
                Some(&format!("{sep}/lib{sep}{sep}/proj{sep}/extra{sep}"))
            ),
            format!("/proj{sep}/lib{sep}/extra")
        );
    }

    #[test]
    fn settings_cache_tracks_generations_and_revisions() {
        let mut cache = HashMap::new();
        assert_eq!(
            parse_add_content_root(&json!({"revision": 1, "values": {}})),
            (1, true)
        );
        assert_eq!(
            parse_add_content_root(
                &json!({"revision": 2, "values": {"addContentRootToPythonPath": "invalid"}})
            ),
            (2, true)
        );
        assert_eq!(
            parse_add_content_root(
                &json!({"revision": 2, "values": {"addContentRootToPythonPath": false}})
            ),
            (2, false)
        );

        assert!(update_setting_cache(&mut cache, "ctx-1", 1, 2, false));
        assert!(!cache["ctx-1"].add_content_root);

        // A stale notification with an older revision in the same generation is ignored.
        assert!(!update_setting_cache(&mut cache, "ctx-1", 1, 1, true));
        assert!(!cache["ctx-1"].add_content_root);

        // A newer revision updates the cached value.
        assert!(update_setting_cache(&mut cache, "ctx-1", 1, 3, true));
        assert!(cache["ctx-1"].add_content_root);

        // A newer workspace generation resets the revision sequence cleanly.
        assert!(update_setting_cache(&mut cache, "ctx-1", 2, 1, false));
        assert!(!cache["ctx-1"].add_content_root);

        // An older generation cannot overwrite a newer generation.
        assert!(!update_setting_cache(&mut cache, "ctx-1", 1, 99, true));
        assert!(!cache["ctx-1"].add_content_root);
    }

    #[test]
    fn ensure_script_params_and_build_marker_detection_match_contract() {
        let params = ensure_script_params("nested/app/run_root.py", true);
        assert_eq!(params["buildSystemID"], "python");
        assert_eq!(params["type"], "python");
        assert_eq!(params["name"], "run_root.py");
        assert_eq!(params["cwd"], ".");
        assert_eq!(params["select"], true);
        assert_eq!(params["start"], "run");
        assert_eq!(params["matchFields"], json!(["targetKind", "script"]));
        assert_eq!(
            params["values"],
            json!({
                "targetKind": "script",
                "script": "nested/app/run_root.py",
                "addContentRootToPythonPath": true,
            })
        );

        let tmp =
            std::env::temp_dir().join(format!("lithe-run-build-marker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        assert!(!has_python_build_marker(tmp.to_str().unwrap()));
        std::fs::write(tmp.join("pyproject.toml"), "[project]\nname = 'demo'\n").unwrap();
        assert!(has_python_build_marker(tmp.to_str().unwrap()));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
