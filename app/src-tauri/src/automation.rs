//! 每个标签至多一份运行中的自动化，前端失联、页面关闭或停止后均不得继续发送。
use crate::commands::AppState;
use maxcom_core::automation::Plan;
use maxcom_engine::automation::{Automation, Event, Outcome};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{ipc::Channel, State};

struct Ticket {
    id: String,
    heartbeat: Mutex<Option<Instant>>,
}

#[derive(Default)]
pub struct Runs(Mutex<HashMap<String, Arc<Ticket>>>);

#[tauri::command]
pub async fn automation_run(
    state: State<'_, AppState>,
    runs: State<'_, Runs>,
    session: String,
    run_id: String,
    plan: Plan,
    capture_dir: Option<PathBuf>,
    updates: Channel<Event>,
) -> Result<Outcome, String> {
    let mgr = state.get_mgr(&session).ok_or("会话已关闭")?;
    let ticket = Arc::new(Ticket {
        id: run_id,
        heartbeat: Mutex::new(Some(Instant::now())),
    });
    {
        let mut active = runs.0.lock().unwrap();
        if active.contains_key(&session) {
            return Err("请先停止当前自动化".into());
        }
        active.insert(session.clone(), ticket.clone());
    }
    let backend = state.inner().clone();
    let name = session.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let stopped = || {
            let alive = ticket
                .heartbeat
                .lock()
                .unwrap()
                .is_some_and(|t| t.elapsed() < Duration::from_secs(10));
            !alive
                || !backend
                    .get_mgr(&name)
                    .is_some_and(|other| Arc::ptr_eq(&mgr, &other))
        };
        let job = Automation::prepare(&mgr, plan, capture_dir)?;
        job.run(&mgr, stopped, |update| {
            updates.send(update).map_err(|e| e.to_string())
        })
    })
    .await;
    runs.0.lock().unwrap().remove(&session);
    result.map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn automation_control(runs: State<'_, Runs>, session: String, run_id: String, stop: bool) {
    if let Some(ticket) = runs
        .0
        .lock()
        .unwrap()
        .get(&session)
        .filter(|v| v.id == run_id)
    {
        let mut live = ticket.heartbeat.lock().unwrap();
        if live.is_some() {
            *live = if stop { None } else { Some(Instant::now()) };
        }
    }
}
