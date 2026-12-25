// SPDX-License-Identifier: BSD-3-Clause
//! MCP `dispatch` and `event`: the same A2A task and CDEvents stage
//! as `aeon run --a2a` and `aeon event`.
use crate::protocol::a2a::Task;
use crate::protocol::bus::Sink;
use crate::protocol::dispatch::{self, EventRequest, Flags};
use crate::protocol::emit::Clock;
use crate::protocol::project;
use serde_json::{Map, Value, json};
use std::path::Path;

type Args = Map<String, Value>;

fn text(args: &Args, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Check a dispatch: the task (with `command` as `liminal.command` when
/// given) must make a run request. Returns the task, run ID and log dir.
/// A task that names no agent (`liminal.agent`) is refused with an error
/// saying so, with or without `command`; no log directory is made for it.
pub fn check_dispatch(args: &Args) -> Result<(Task, String, std::path::PathBuf), String> {
    let mut value = args
        .get("task")
        .cloned()
        .ok_or("dispatch: task is required")?;
    if let Some(command) = args.get("command") {
        // The task itself, also when it comes as `{"task": Task}`.
        let task = match value.get("task") {
            Some(_) => &mut value["task"],
            None => &mut value,
        };
        let metadata = task
            .as_object_mut()
            .ok_or("dispatch: task must be an object")?
            .entry("metadata")
            .or_insert(Value::Null);
        if metadata.is_null() {
            *metadata = json!({});
        }
        metadata
            .as_object_mut()
            .ok_or("dispatch: metadata must be an object")?
            .insert("liminal.command".into(), command.clone());
    }
    let mut task = Task::from_value(&value).map_err(|e| format!("dispatch: {e}"))?;
    let req = dispatch::request(&task, Flags::default()).map_err(|e| format!("dispatch: {e}"))?;
    // The started run must use the same run ID.
    task.metadata
        .insert("liminal.run".into(), req.run_id.clone().into());
    Ok((task, req.run_id, req.log_dir))
}

/// Start `aeon run --a2a` for the task under ROOT; it runs on its own.
pub fn dispatch(root: &Path, args: &Args) -> Result<Value, String> {
    dispatch_known(root, &crate::store::default_root(), args)
}

/// [`dispatch`], with the list of projects in `state`.
pub fn dispatch_known(root: &Path, state: &Path, args: &Args) -> Result<Value, String> {
    if let Some(why) = crate::run::pause::notice(state).map_err(|e| e.to_string())? {
        return Err(format!("dispatch refused: {why}"));
    }
    let (mut task, run_id, log_dir) = check_dispatch(args)?;
    project::check(&mut task, state).map_err(|e| format!("dispatch: {e}"))?;
    let dir = root.join(&log_dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join("a2a-task.json");
    let body = crate::canonical::to_string_pretty(
        &task.to_value(crate::protocol::a2a::TaskState::Submitted),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(&file, body).map_err(|e| e.to_string())?;
    let command = run_command(&file, root).and_then(|mut command| command.spawn());
    let mut child = command.map_err(|e| e.to_string())?;
    let pid = child.id();
    // Without somebody who waits, the ended run stays as a zombie under Linux.
    std::thread::spawn(move || child.wait());
    Ok(json!({"taskId": task.id, "runId": run_id, "pid": pid, "log": log_dir}))
}

/// The `aeon run` of a task file, in the folder `root`.
pub(super) fn run_command(file: &Path, root: &Path) -> std::io::Result<std::process::Command> {
    let mut command = crate::quiet::command(std::env::current_exe()?);
    crate::settings::hand(&mut command);
    command.arg("run").arg("--a2a").arg(file).current_dir(root);
    Ok(command)
}

/// The `event` tool's request.
pub fn event_request(args: &Args) -> Result<EventRequest, String> {
    let mut req = EventRequest {
        kind: text(args, "type").ok_or("event: type is required")?,
        task: text(args, "task").ok_or("event: task is required")?,
        agent: text(args, "agent"),
        model: text(args, "model"),
        effort: text(args, "effort"),
        run: text(args, "run_id"),
        ..EventRequest::default()
    };
    req.detail.subject = text(args, "subject");
    req.detail.repo = text(args, "repo");
    req.detail.outcome = text(args, "outcome");
    req.detail.reason = text(args, "reason");
    if let Some(commit) = text(args, "commit") {
        req.change("commit", commit.into());
    }
    for field in dispatch::CHANGE_NUMBERS {
        if let Some(n) = args.get(*field).and_then(Value::as_u64) {
            req.change(field, n.into());
        }
    }
    if let Some(usd) = args.get("cost_usd").and_then(Value::as_f64) {
        req.cost(usd).map_err(|e| format!("event: {e}"))?;
    }
    type Say = fn(&mut EventRequest, &str) -> Result<(), String>;
    for (key, say) in [
        ("title", EventRequest::title as Say),
        ("reviewer", EventRequest::reviewer),
        ("at", EventRequest::at),
    ] {
        if let Some(said) = text(args, key) {
            say(&mut req, &said).map_err(|e| format!("event: {e}"))?;
        }
    }
    Ok(req)
}

pub fn event(
    args: &Args,
    state: &Path,
    sinks: Vec<Box<dyn Sink>>,
    clock: Clock,
) -> Result<Value, String> {
    let mut req = event_request(args)?;
    req.task = project::check_id(&req.task, state).map_err(|e| format!("event: {e}"))?;
    req.timely(state, crate::clock::now())
        .map_err(|e| format!("event: {e}"))?;
    dispatch::event(&req, sinks, clock).map_err(|e| format!("event: {e}"))
}
