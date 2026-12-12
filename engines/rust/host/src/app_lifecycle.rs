use crate::{
    app_catalog::{Application, LaunchPlan},
    app_process::Process,
    teardown_watchdog::SessionStop,
    Query,
};
use anyhow::{bail, ensure, Context, Result};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, Weak,
    },
    thread,
    time::{Duration, Instant},
};

pub struct ApplicationSession {
    pub id: i32,
    pub owner: Vec<u8>,
    pub stop: AtomicBool,
    pub done: AtomicBool,
    streams: Mutex<Vec<Weak<SessionStop>>>,
}
impl ApplicationSession {
    pub(crate) fn new(app_id: i32, owner: &[u8], stream: &Arc<SessionStop>) -> Arc<Self> {
        Arc::new(Self {
            id: app_id,
            owner: owner.into(),
            stop: false.into(),
            done: false.into(),
            streams: Mutex::new(vec![Arc::downgrade(stream)]),
        })
    }
    pub(crate) fn attach(&self, stream: &Arc<SessionStop>) -> Result<()> {
        let mut streams = self.streams.lock().unwrap();
        ensure!(
            !self.stop.load(Ordering::Acquire) && !self.done.load(Ordering::Acquire),
            "application is closing"
        );
        streams.retain(|previous| previous.strong_count() != 0);
        streams.push(Arc::downgrade(stream));
        Ok(())
    }

    fn stop_streams(&self) {
        self.stop.store(true, Ordering::Release);
        let mut streams = self.streams.lock().unwrap();
        for stream in streams.drain(..).filter_map(|stop| stop.upgrade()) {
            stream.request();
        }
    }
    pub fn start(
        self: &Arc<Self>,
        app: &Application,
        query: &Query,
        on_finished: impl FnOnce() + Send + 'static,
    ) -> Result<mpsc::Receiver<Result<()>>> {
        let env = environment(app, query);
        let plan = app.plan.clone();
        let session = self.clone();
        let (send, receive) = mpsc::channel();
        thread::Builder::new()
            .name("piulink-application".into())
            .spawn(move || {
                let launched = Running::launch(plan, env, &session.stop);
                let error = match launched {
                    Ok(mut app) => {
                        if send.send(Ok(())).is_ok() {
                            while !session.stop.load(Ordering::Acquire)
                                && app.running().unwrap_or(false)
                            {
                                thread::sleep(Duration::from_millis(30));
                            }
                        }
                        session.stop_streams();
                        app.cleanup();
                        None
                    }
                    Err(error) => Some(error),
                };
                session.done.store(true, Ordering::Release);
                on_finished();
                if let Some(error) = error {
                    let _ = send.send(Err(error));
                }
            })?;
        Ok(receive)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_completion_runs_after_the_application_ends_or_fails_to_start() {
        let scratch = tempfile::tempdir().unwrap();
        let missing = scratch.path().join("does-not-exist.exe");
        let entries = serde_json::json!({"env": {}, "apps": [
            {"name":"Retained app","prep-cmd":[{}]},
            {"name":"Unavailable app","cmd":missing}
        ]});
        std::fs::write(scratch.path().join("apps.json"), entries.to_string()).unwrap();
        let catalog = crate::app_catalog::Catalog::open(scratch.path(), scratch.path().into(), false).unwrap();
        for app in catalog.applications().iter() {
            let stop = Arc::new(SessionStop::default());
            let session = ApplicationSession::new(app.id, b"owner", &stop);
            let worker = session.clone();
            let (notify, finished) = mpsc::channel();
            let ready = session.start(app, &Query::new(), move || {
                notify.send(worker.done.load(Ordering::Acquire)).unwrap();
            }).unwrap();
            let result = ready.recv_timeout(Duration::from_secs(3)).unwrap();
            if app.plan.command.is_empty() {
                assert!(result.is_ok());
                assert!(finished.try_recv().is_err());
                session.stop.store(true, Ordering::Release);
            } else {
                assert!(result.is_err());
            }
            assert!(finished.recv_timeout(Duration::from_secs(3)).unwrap());
        }
    }

    #[test]
    fn application_exit_stops_each_attached_stream_and_refuses_late_joins() {
        let first = Arc::new(SessionStop::default());
        let second = Arc::new(SessionStop::default());
        let disconnected = Arc::new(SessionStop::default());
        let app = ApplicationSession::new(1, b"paired owner", &first);
        app.attach(&disconnected).unwrap();
        drop(disconnected);
        app.attach(&second).unwrap();

        assert_eq!(app.streams.lock().unwrap().len(), 2);
        app.stop_streams();
        assert!(first.flag().load(Ordering::Acquire));
        assert!(second.flag().load(Ordering::Acquire));
        assert!(app.attach(&Arc::new(SessionStop::default())).is_err());
    }
}

fn environment(app: &Application, q: &Query) -> BTreeMap<String, String> {
    let mut env: BTreeMap<_, _> = app
        .plan
        .environment
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut set = |key: &str, value: String| {
        env.insert(format!("SUNSHINE_{key}"), value);
    };
    set("APP_ID", app.id.to_string());
    set("APP_NAME", app.name.clone());
    let mut mode = q.get("mode").map(String::as_str).unwrap_or("").split('x');
    for key in ["CLIENT_WIDTH", "CLIENT_HEIGHT", "CLIENT_FPS"] {
        set(
            key,
            mode.next()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(0)
                .to_string(),
        );
    }
    let num = |field: &str, default| {
        q.get(field)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(default)
    };
    for (field, key) in [
        ("hdrmode", "CLIENT_HDR"),
        ("localaudioplaymode", "CLIENT_HOST_AUDIO"),
        ("sops", "CLIENT_ENABLE_SOPS"),
    ] {
        set(key, (num(field, 0) != 0).to_string());
    }
    set("CLIENT_GCMAP", num("gcmap", 0).to_string());
    if let Some(layout) = match num("surroundaudioinfo", 196610) & 65535 {
        2 => Some("2.0"),
        6 => Some("5.1"),
        8 => Some("7.1"),
        _ => None,
    } {
        set("CLIENT_AUDIO_CONFIGURATION", layout.into());
    }
    set(
        "CLIENT_AUDIO_SURROUND_PARAMS",
        q.get("surroundparams")
            .filter(|s| s.len() <= 11 && s.bytes().all(|b| b.is_ascii_digit()))
            .cloned()
            .unwrap_or_default(),
    );
    env
}

struct Running {
    plan: LaunchPlan,
    env: BTreeMap<String, String>,
    output: Option<File>,
    main: Option<Process>,
    completed: usize,
    started: Instant,
    detached: bool,
}

impl Running {
    fn launch(plan: LaunchPlan, env: BTreeMap<String, String>, stop: &AtomicBool) -> Result<Self> {
        let output = match plan.output.as_str() {
            "" | "null" => None,
            path => Some(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .context("opening application output")?,
            ),
        };
        let mut app = Self {
            plan,
            env,
            output,
            main: None,
            completed: 0,
            started: Instant::now(),
            detached: false,
        };
        let result = app.start(stop);
        if let Err(e) = result {
            app.cleanup();
            return Err(e);
        }
        Ok(app)
    }
    fn start(&mut self, stop: &AtomicBool) -> Result<()> {
        for step in &self.plan.prep {
            ensure!(
                !stop.load(Ordering::Acquire),
                "application launch cancelled"
            );
            if !step.run.is_empty() {
                self.run_step(&step.run, Some(stop), None)?;
            }
            self.completed += 1;
        }
        for command in &self.plan.detached {
            ensure!(
                !stop.load(Ordering::Acquire),
                "application launch cancelled"
            );
            if self.spawn(command, false).is_err() {
                eprintln!("A configured detached application did not start");
            }
        }
        ensure!(
            !stop.load(Ordering::Acquire),
            "application launch cancelled"
        );
        if !self.plan.command.is_empty() {
            self.main = Some(self.spawn(&self.plan.command, true)?);
        }
        self.started = Instant::now();
        Ok(())
    }
    fn spawn(&self, command: &str, tracked: bool) -> Result<Process> {
        Process::spawn(
            command,
            &self.plan.directory,
            &self.env,
            self.output.as_ref(),
            tracked,
        )
    }
    fn run_step(&self, cmd: &str, stop: Option<&AtomicBool>, deadline: Option<Instant>) -> Result<()> {
        let child = self.spawn(cmd, true)?;
        loop {
            if let Some(code) = child.exit_code()? {
                ensure!(code == 0, "application preparation exited with code {code}");
                child.release_descendants()?;
                return Ok(());
            }
            if deadline.is_some_and(|until| Instant::now() >= until) {
                child.close(Duration::ZERO);
                bail!("application cleanup timed out");
            }
            if stop.is_some_and(|s| s.load(Ordering::Acquire)) {
                child.close(Duration::ZERO);
                bail!("application preparation cancelled");
            }
            thread::sleep(Duration::from_millis(15));
        }
    }
    fn running(&mut self) -> Result<bool> {
        let Some(child) = &self.main else {
            return Ok(true);
        };
        use crate::process_state::{observe, ApplicationState};
        if self.detached {
            return Ok(true);
        }
        let state = observe(
            false,
            self.plan.wait_all,
            self.plan.wait_all && child.group_running()?,
            child.exit_code()?,
            self.plan.auto_detach,
            self.started.elapsed(),
        );
        self.detached = state == ApplicationState::Detached;
        Ok(state != ApplicationState::Exited)
    }
    fn cleanup(&mut self) {
        if let Some(child) = self.main.take() {
            child.close(Duration::from_secs(self.plan.exit_timeout));
        }
        let deadline = Instant::now() + Duration::from_secs(self.plan.exit_timeout.max(1));
        while self.completed > 0 {
            self.completed -= 1;
            let cmd = &self.plan.prep[self.completed].undo;
            if !cmd.is_empty() && self.run_step(cmd, None, Some(deadline)).is_err() {
                eprintln!("A configured application undo command failed");
            }
        }
    }
}
