//! The jobs: work of one session that can outlive the tool call that starts it. A job is a process or the work of a
//! plugin. A job in a call stays hidden until a background request moves it. When a job without a call ends by itself, its
//! session gets one report. A stop ends it without a report. The list outlives a reload of the JavaScript.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::rc::Rc;

use rustix::process::{Pid, Signal};
use yuke_engine::CancellationToken;
use yuke_protocol::{Input, JobId, JobKind, JobState, SessionId};

use crate::processes::signal_group;
use crate::tools::SessionHost;

/// The source of the report of a process.
const PROCESS_SOURCE: &str = "host:jobs";

/// The answer to a job start after the shutdown.
const SHUTTING_DOWN: &str = "the job did not start: yuke is shutting down";
/// The answer to a job start after the close of its session.
const SESSION_CLOSED: &str = "the job did not start: its session is closed";
/// The answer to a job start in a process that ends with its turn.
const NO_JOBS: &str =
    "This run ends with its turn, so it cannot start a background job. Run the command without background.";

/// The jobs of this process, of each session.
pub struct Jobs {
    list: Rc<RefCell<List>>,
}

impl fmt::Debug for Jobs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Jobs")
            .field("starts", &self.list.borrow().starts)
            .finish_non_exhaustive()
    }
}

/// The jobs, and whether the list still takes a job.
struct List {
    /// Each job from its start to the delivery of its end, so a close and a shutdown wait for the whole job.
    running: Vec<Rc<Job>>,
    /// The consumer shut the jobs down, so a job start fails.
    closed: bool,
    /// Whether a job can start. A process that ends with its turn has no one to receive the end of a job.
    starts: bool,
}

impl List {
    /// Whether [`Jobs::move_to_background`] would move a job of `session`.
    fn has_movable(&self, session: SessionId) -> bool {
        self.starts && self.running.iter().any(|job| job.movable(session))
    }
}

/// Tell `owner` whether a job of its session can move now. The caller holds no borrow of `list`.
fn tell_movable(list: &RefCell<List>, owner: &dyn SessionHost) {
    let available = list.borrow().has_movable(owner.session_id());
    owner.background_changed(available);
}

/// A background job. The list and the [`RunningJob`] share it.
pub(crate) struct Job {
    pub(crate) id: String,
    label: String,
    kind: JobKind,
    owner: Rc<dyn SessionHost>,
    /// Whether the process runs, or the plugin has not ended the job yet.
    live: Cell<bool>,
    /// The process group of a live process.
    group: Cell<Option<Pid>>,
    pub(crate) stop: CancellationToken,
    /// A stop of this one job came, so the job sends no report.
    silenced: Cell<bool>,
    /// Cancelled after the job left the list.
    ended: CancellationToken,
    /// Cancelled when the job runs without a call. Until then a call waits for the job, and neither a list nor a stop
    /// finds it.
    pub(crate) moved: CancellationToken,
}

impl Job {
    /// Whether a background request of `session` moves the job. A stopped job ends with its call.
    fn movable(&self, session: SessionId) -> bool {
        self.owner.session_id() == session && !self.moved.is_cancelled() && !self.stop.is_cancelled()
    }

    /// Whether a stop of `session` finds the job, and a list shows it.
    fn listed(&self, session: SessionId) -> bool {
        self.owner.session_id() == session && self.moved.is_cancelled() && self.live.get()
    }

    /// The process of the job started in `group`.
    pub(crate) fn started(&self, group: Pid) {
        self.group.set(Some(group));
        self.live.set(true);
    }

    fn in_state(&self, state: JobState, code: Option<i32>) -> yuke_protocol::Job {
        let mut kind = self.kind.clone();
        if let JobKind::Process { exit_code, .. } = &mut kind {
            *exit_code = code;
        }
        yuke_protocol::Job {
            id: JobId(self.id.clone()),
            label: self.label.clone(),
            state,
            kind,
        }
    }

    /// Show the job in the lists of its session.
    pub(crate) fn announce(&self) {
        self.owner.job_changed(self.in_state(JobState::Running, None));
    }

    /// Show the end of the job. A later stop finds no job. Answer whether the session gets a report: not after a stop.
    pub(crate) fn finish(&self, stopped: bool, exit_code: Option<i32>) -> bool {
        self.live.set(false);
        let state = if stopped { JobState::Stopped } else { JobState::Ended };
        self.owner.job_changed(self.in_state(state, exit_code));
        !stopped && !self.silenced.get()
    }

    /// Send the one report of the job to its session. The user reads `{label} · {status}`.
    pub(crate) async fn report(&self, status: &str, text: &str) {
        let source = match &self.kind {
            JobKind::Process { .. } => PROCESS_SOURCE,
            JobKind::Plugin { plugin } => plugin,
        };
        let (id, label) = (&self.id, &self.label);
        let input = Input::job_report(
            source,
            JobId(id.clone()),
            &format!("{label} · {status}"),
            &format!("{id} {label}: {status}.\n{text}"),
        );
        self.owner.accept_input(input).await;
    }
}

impl Jobs {
    /// The jobs of this process.
    pub(crate) fn new(starts: bool) -> Self {
        Self {
            list: Rc::new(RefCell::new(List {
                running: Vec::new(),
                closed: false,
                starts,
            })),
        }
    }

    /// Add a job of `owner` to the list, so a close or a shutdown finds it in each state. With `in_call`, a call waits for
    /// it. The caller runs the job, and the drop of the answer ends it. An error is a text for the caller.
    pub(crate) fn add(
        &self,
        owner: Rc<dyn SessionHost>,
        id: String,
        label: &str,
        kind: JobKind,
        in_call: bool,
    ) -> Result<RunningJob, String> {
        // A job in a call ends with its call, so a process that ends with its turn can run it.
        if !self.list.borrow().starts && !in_call {
            return Err(NO_JOBS.to_owned());
        }
        let closed = owner.is_closed();
        let mut list = self.list.borrow_mut();
        if list.closed {
            return Err(SHUTTING_DOWN.to_owned());
        }
        if closed {
            return Err(SESSION_CLOSED.to_owned());
        }
        let session = owner.session_id();
        if list
            .running
            .iter()
            .any(|job| job.owner.session_id() == session && job.id == id)
        {
            return Err(format!("the job did not start: the job {id} still runs"));
        }
        let job = Rc::new(Job {
            id,
            label: short_label(label),
            // A process is live after its spawn.
            live: Cell::new(matches!(kind, JobKind::Plugin { .. })),
            kind,
            owner,
            group: Cell::default(),
            stop: CancellationToken::new(),
            silenced: Cell::default(),
            ended: CancellationToken::new(),
            moved: CancellationToken::new(),
        });
        if !in_call {
            job.moved.cancel();
        }
        list.running.push(Rc::clone(&job));
        drop(list);
        tell_movable(&self.list, &*job.owner);
        Ok(RunningJob {
            job,
            list: Rc::clone(&self.list),
        })
    }

    /// Move each job of `session` that a call waits for out of its call. The call answers, and the job goes on. A process
    /// that ends with its turn has no one to receive the end of a job, so its jobs stay in their calls.
    pub fn move_to_background(&self, session: SessionId) {
        let owner = {
            let list = self.list.borrow();
            if !list.starts {
                return;
            }
            let mut owner = None;
            for job in list.running.iter().filter(|job| job.movable(session)) {
                job.moved.cancel();
                owner = Some(Rc::clone(&job.owner));
            }
            owner
        };
        if let Some(owner) = owner {
            tell_movable(&self.list, &*owner);
        }
    }

    /// Stop the running job `id` of `session`, and wait for its end. Answer `false` when `session` runs no such job.
    /// [`SessionHost::job_changed`] gets the end before the answer. A stopped job sends no report. A plugin that ignores
    /// the stop makes this wait, so a caller that must not block drops the wait.
    pub async fn stop(&self, session: SessionId, id: &str) -> bool {
        let ended = {
            let list = self.list.borrow();
            let Some(job) = list.running.iter().find(|job| job.id == id && job.listed(session)) else {
                return false;
            };
            job.silenced.set(true);
            job.stop.cancel();
            job.ended.clone()
        };
        ended.cancelled().await;
        true
    }

    /// Stop each job of `session`, and wait until each job has ended and delivered its end. A stopped job sends no report,
    /// and a process that ended by itself before the stop still delivers its end.
    pub async fn close_session(&self, session: SessionId) {
        let ends: Vec<_> = self
            .list
            .borrow()
            .running
            .iter()
            .filter(|job| job.owner.session_id() == session)
            .map(|job| {
                job.stop.cancel();
                job.ended.clone()
            })
            .collect();
        for ended in ends {
            ended.cancelled().await;
        }
    }

    /// The running jobs of `session`, oldest first.
    pub fn running(&self, session: SessionId) -> Vec<yuke_protocol::Job> {
        self.list
            .borrow()
            .running
            .iter()
            .filter(|job| job.listed(session))
            .map(|job| job.in_state(JobState::Running, None))
            .collect()
    }

    /// Refuse each later job, stop each running job, and wait for the ends.
    pub(crate) async fn shutdown(&self) {
        let ends: Vec<_> = {
            let mut list = self.list.borrow_mut();
            list.closed = true;
            list.running
                .iter()
                .map(|job| {
                    job.stop.cancel();
                    job.ended.clone()
                })
                .collect()
        };
        for ended in ends {
            ended.cancelled().await;
        }
    }
}

impl Drop for Jobs {
    /// Kill each running process, so no job outlives the consumer. A shutdown has already stopped them with a grace. A
    /// killed job sends no report, also when its task sees the exit of the process before the stop.
    fn drop(&mut self) {
        let mut list = self.list.borrow_mut();
        list.closed = true;
        for job in &list.running {
            job.silenced.set(true);
            job.stop.cancel();
            if let Some(group) = job.group.get().filter(|_| job.live.get()) {
                // The system refused the kill, and the consumer has nothing left to tell.
                _ = signal_group(group, Signal::KILL);
            }
        }
    }
}

/// The hold of the one who runs a job. The drop removes the job from the list, then tells each waiter, so a waiter finds
/// the list without it.
pub(crate) struct RunningJob {
    pub(crate) job: Rc<Job>,
    list: Rc<RefCell<List>>,
}

impl RunningJob {
    /// Ask the job to stop, as the cancel of its call does. The call no longer waits, so no request moves the job.
    pub(crate) fn cancel(&self) {
        self.job.stop.cancel();
        tell_movable(&self.list, &*self.job.owner);
    }

    /// End a job of a plugin. Answer `true` when a call still waits for it: the call takes the answer, and the job never
    /// showed. Else `report` goes to the session as the status and the text of the one report, unless a stop came. The list
    /// keeps the job until the session receives its report.
    pub(crate) fn end(self, report: Option<(String, String)>) -> bool {
        if !self.job.moved.is_cancelled() {
            return true;
        }
        if self.job.finish(self.job.stop.is_cancelled(), None)
            && let Some((status, text)) = report
        {
            tokio::task::spawn_local(async move { self.job.report(&status, &text).await });
        }
        false
    }
}

impl Drop for RunningJob {
    fn drop(&mut self) {
        self.list.borrow_mut().running.retain(|job| !Rc::ptr_eq(job, &self.job));
        tell_movable(&self.list, &*self.job.owner);
        self.job.stop.cancel();
        self.job.moved.cancel();
        self.job.ended.cancel();
    }
}

/// The first line of `text`, at most 60 characters, so that a report and a list show one row for a job.
fn short_label(text: &str) -> String {
    let text = text.trim();
    let (line, more) = text.split_once('\n').map_or((text, false), |(line, _)| (line, true));
    if more || line.chars().count() > 60 {
        format!("{}...", line.chars().take(57).collect::<String>())
    } else {
        line.to_owned()
    }
}
