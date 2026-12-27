//! The group chat itself: who has seen what, whose turn it is, and what the
//! window is told about it. Everything runs in one task, so there is a single
//! owner for the conversation and no locking.

use serde::Serialize;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use tokio::{
    sync::mpsc::{self, UnboundedReceiver},
    task::JoinHandle,
    time::{interval, MissedTickBehavior},
};
use tokio_util::sync::CancellationToken;

use crate::{
    agents::{Agent, AgentEvent, ModelChoice},
    lang::{self, tr},
    render::markdown,
    store::{now, Chat, ChatInfo, Msg, Settings, Store, Who},
};

const AIS: [Who; 2] = [Who::Claude, Who::Gpt];
/// Redraw a reply that is being written at most this often.
const FRAME: Duration = Duration::from_millis(33);
/// A restarted model gets the recent past, not an endless one.
const REPLAY_MESSAGES: usize = 80;
const PASS: &str = "[PASS]";

pub enum Cmd {
    /// The page is ready. Carries the language Windows is set to.
    Hello(String),
    Send { text: String, target: String },
    Continue,
    Stop,
    New,
    Open(String),
    Delete(String),
    Settings(Settings),
    Retry,
}

#[derive(Clone, Serialize)]
pub struct MsgView {
    id: u64,
    who: Who,
    /// Markdown source, for copying.
    text: String,
    html: String,
    at: u64,
    stopped: bool,
}

#[derive(Clone, Serialize)]
#[serde(tag = "t", rename_all = "camelCase")]
enum Ev {
    Loaded { id: String, msgs: Vec<MsgView> },
    Chats { list: Vec<ChatInfo> },
    Settings { settings: Settings },
    Msg { msg: MsgView },
    Typing { who: Who },
    Partial { who: Who, html: String },
    TypingEnd { who: Who, passed: bool },
    Queue { order: Vec<Who> },
    Agent { who: Who, state: &'static str, model: String, models: Vec<ModelChoice>, error: String },
    Usage { who: Who, percent: f64, resets_at: i64 },
    Notice { text: String },
}

fn view(m: &Msg) -> MsgView {
    let html = if AIS.contains(&m.who) { markdown(&m.text) } else { String::new() };
    MsgView { id: m.id, who: m.who, text: m.text.clone(), html, at: m.at, stopped: m.stopped }
}

fn slot(who: Who) -> usize {
    (who == Who::Gpt) as usize
}

/// Where an agent is right now. Starting takes a second or two, so it happens
/// on the side: whoever is ready first can already answer.
enum Seat {
    Here(Agent),
    Starting(JoinHandle<Agent>),
    Speaking,
}

/// Tells the window how each AI is doing, and remembers it: an AI can be ready
/// before the page has loaded far enough to hear about it.
#[derive(Clone)]
struct Status {
    app: AppHandle,
    last: Arc<Mutex<[Option<Ev>; 2]>>,
}

impl Status {
    fn set(&self, a: &Agent, model: &str, error: Option<&String>) {
        let ev = Ev::Agent {
            who: a.who(),
            state: match (error, a.alive()) {
                (Some(_), _) => "error",
                (None, true) => "ready",
                (None, false) => "starting",
            },
            model: model.into(),
            models: a.models(),
            error: error.cloned().unwrap_or_default(),
        };
        let mut last = self.last.lock().unwrap();
        last[slot(a.who())] = Some(ev.clone());
        // Sent while holding the lock, so the window sees changes in order.
        let _ = self.app.emit("room", ev);
    }

    fn repeat(&self) {
        for ev in self.last.lock().unwrap().iter().flatten() {
            let _ = self.app.emit("room", ev.clone());
        }
    }
}

pub struct Room {
    app: AppHandle,
    status: Status,
    store: Store,
    settings: Settings,
    chat: Chat,
    seats: [Seat; 2],
    /// How much of the chat each agent has been shown.
    seen: [usize; 2],
    queue: VecDeque<usize>,
    /// Who opens the next round, so that neither always gets the first word.
    opener: usize,
}

impl Room {
    pub fn new(app: AppHandle, store: Store) -> Self {
        let settings = store.settings();
        lang::set(&settings.lang);
        let seats = AIS.map(|w| Seat::Here(Agent::new(w, &settings)));
        Self {
            status: Status { app: app.clone(), last: Default::default() },
            app,
            store,
            settings,
            chat: Chat::new(),
            seats,
            seen: [0; 2],
            queue: VecDeque::new(),
            opener: 0,
        }
    }

    pub async fn run(mut self, mut rx: UnboundedReceiver<Cmd>) {
        self.start_agents();
        let mut waiting: VecDeque<Cmd> = VecDeque::new();
        loop {
            let cmd = match waiting.pop_front() {
                Some(c) => c,
                None => match rx.recv().await {
                    Some(c) => c,
                    None => return,
                },
            };
            self.apply(cmd);
            while let Some(i) = self.queue.pop_front() {
                if self.has_news(i) {
                    self.emit_queue(Some(i));
                    self.speak(i, &mut rx, &mut waiting).await;
                }
            }
            self.emit_queue(None);
        }
    }

    fn apply(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Hello(system) => self.hello(system),
            Cmd::Send { text, target } => self.hear(text, &target, None),
            Cmd::Continue => {
                self.push(
                    Who::Room,
                    format!(
                        "{} wants you two to keep discussing this between yourselves. Move it forward: \
                         settle what you disagree on, or go deeper.",
                        self.settings.name
                    ),
                    false,
                );
                self.plan(&AIS.map(slot), self.settings.rounds.max(2), None);
            }
            Cmd::Stop => self.queue.clear(),
            Cmd::New if self.chat.msgs.is_empty() => {}
            Cmd::New => self.switch_to(Chat::new()),
            Cmd::Open(id) => {
                if let Some(chat) = self.store.load(&id) {
                    self.switch_to(chat);
                }
            }
            Cmd::Delete(id) => {
                self.store.delete(&id);
                if id == self.chat.id {
                    self.switch_to(Chat::new());
                }
                self.emit_chats();
            }
            Cmd::Settings(new) => {
                let new = new.tidy();
                let restart = self.needs_restart(&new);
                self.settings = new.clone();
                lang::set(&new.lang);
                if let Err(e) = self.store.save_settings(&new) {
                    self.notice(format!("{}: {e}", tr("الإعدادات ماتحفظتش", "The settings were not saved")));
                }
                self.emit(Ev::Settings { settings: new.clone() });
                if restart {
                    for (seat, who) in self.seats.iter_mut().zip(AIS) {
                        if let Seat::Starting(task) = seat {
                            task.abort();
                        }
                        *seat = Seat::Here(Agent::new(who, &new));
                    }
                    self.start_agents();
                }
            }
            Cmd::Retry => self.start_agents(),
        }
    }

    /// Name, models and effort are fixed when a process starts.
    fn needs_restart(&self, new: &Settings) -> bool {
        let light = Settings { rounds: new.rounds, lang: new.lang.clone(), ..self.settings.clone() };
        light != *new
    }

    // ------------------------------------------------------------- turns ---

    fn name(&self, who: Who) -> &str {
        match who {
            Who::User => &self.settings.name,
            Who::Claude => "Claude",
            Who::Gpt => "ChatGPT",
            Who::Room => "Trio app",
        }
    }

    /// A message from the user, possibly while `busy` is still talking.
    fn hear(&mut self, text: String, target: &str, busy: Option<usize>) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let mut order = mentions(&text);
        if order.is_empty() {
            order = match target {
                "claude" => vec![0],
                "gpt" => vec![1],
                _ => vec![self.opener, 1 - self.opener],
            };
        }
        if self.chat.title.is_empty() {
            self.chat.title = text.lines().next().unwrap_or("").chars().take(48).collect();
        }
        self.push(Who::User, text, false);
        self.emit_chats();
        let rounds = if order.len() > 1 { self.settings.rounds } else { 1 };
        self.plan(&order, rounds, busy);
    }

    fn plan(&mut self, order: &[usize], rounds: usize, busy: Option<usize>) {
        let mut order = order.to_vec();
        if order.len() > 1 {
            // Let the one who is not in the middle of a reply go first.
            if let Some(b) = busy {
                order = vec![1 - b, b];
            }
            self.opener = 1 - order[0];
        }
        self.queue = order.iter().copied().cycle().take(order.len() * rounds).collect();
    }

    /// Nobody is asked to speak again when nothing was said since their last turn.
    fn has_news(&self, i: usize) -> bool {
        let fresh = match &self.seats[i] {
            Seat::Here(a) => a.fresh() || !a.alive(),
            _ => true,
        };
        let from = if fresh { 0 } else { self.seen[i].min(self.chat.msgs.len()) };
        self.chat.msgs[from..].iter().any(|m| m.who != AIS[i])
    }

    fn compose(&self, i: usize, fresh: bool) -> String {
        let all = &self.chat.msgs;
        let from = if fresh { all.len().saturating_sub(REPLAY_MESSAGES) } else { self.seen[i].min(all.len()) };
        let mut out = String::new();
        if fresh && all.len() - from > 1 {
            out.push_str("The chat so far, oldest first:\n\n");
        }
        for m in &all[from..] {
            if m.who == AIS[i] && !fresh {
                continue;
            }
            // An AI must not be able to fake a line from somebody else.
            let text = if m.who == Who::User { m.text.clone() } else { m.text.replace("\n[", "\n [") };
            out.push_str(&format!("[{}]: {}\n\n", self.name(m.who), text));
        }
        out.push_str(&format!("(Your turn, {}.)", self.name(AIS[i])));
        out
    }

    async fn speak(&mut self, i: usize, rx: &mut UnboundedReceiver<Cmd>, waiting: &mut VecDeque<Cmd>) {
        let who = AIS[i];
        self.emit(Ev::Typing { who });
        self.start(i);
        let mut agent = match std::mem::replace(&mut self.seats[i], Seat::Speaking) {
            Seat::Here(a) => a,
            // The start has its own time limit, so this wait always ends.
            Seat::Starting(task) => task.await.unwrap_or_else(|_| Agent::new(who, &self.settings)),
            Seat::Speaking => return,
        };
        if !agent.alive() {
            // It has already said why on its way out.
            self.seats[i] = Seat::Here(agent);
            self.emit(Ev::TypingEnd { who, passed: false });
            return;
        }

        let input = self.compose(i, agent.fresh());
        self.seen[i] = self.chat.msgs.len();
        let cancel = CancellationToken::new();
        let (tx, mut deltas) = mpsc::unbounded_channel();
        let mut draft = String::new();
        let mut dirty = false;
        let mut model = None;
        let mut tick = interval(FRAME);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);

        let result = {
            let turn = agent.turn(&input, &tx, &cancel);
            tokio::pin!(turn);
            loop {
                tokio::select! {
                    biased;
                    Some(cmd) = rx.recv() => match cmd {
                        Cmd::Send { text, target } => self.hear(text, &target, Some(i)),
                        Cmd::Hello(system) => self.hello(system),
                        // Rounds and language must not cut anyone off.
                        Cmd::Settings(new) if !self.needs_restart(&new) => self.apply(Cmd::Settings(new)),
                        Cmd::Continue => {}
                        Cmd::Stop => {
                            self.queue.clear();
                            cancel.cancel();
                        }
                        other => {
                            self.queue.clear();
                            cancel.cancel();
                            waiting.push_back(other);
                        }
                    },
                    Some(ev) = deltas.recv() => match ev {
                        AgentEvent::Delta(d) => {
                            draft.push_str(&d);
                            dirty = true;
                        }
                        AgentEvent::Usage { percent, resets_at } => {
                            self.emit(Ev::Usage { who, percent, resets_at })
                        }
                        AgentEvent::Model(m) => model = Some(m),
                    },
                    done = &mut turn => break done,
                    _ = tick.tick(), if dirty => {
                        dirty = false;
                        let shown = clean(&draft, self.name(who));
                        // Keep a reply that may turn out to be "[PASS]" to ourselves.
                        if !shown.is_empty() && !PASS.starts_with(shown) {
                            self.emit(Ev::Partial { who, html: markdown(shown) });
                        }
                    }
                }
            }
        };

        // Whatever arrived together with the end of the turn.
        while let Ok(ev) = deltas.try_recv() {
            match ev {
                AgentEvent::Usage { percent, resets_at } => self.emit(Ev::Usage { who, percent, resets_at }),
                AgentEvent::Model(m) => model = Some(m),
                AgentEvent::Delta(d) => draft.push_str(&d),
            }
        }
        if let (Some(m), Agent::Claude(_)) = (&model, &agent) {
            self.status.set(&agent, m, None);
        }

        let (text, stopped, error) = match result {
            Ok(done) => (done.text, done.cancelled, None),
            Err(e) => (draft, true, Some(e)),
        };
        let text = clean(&text, self.name(who)).to_string();
        let passed = text == PASS;
        self.emit(Ev::TypingEnd { who, passed });
        if !passed && !text.is_empty() {
            self.push(who, text, stopped);
        }
        if let Some(e) = error {
            self.status.set(&agent, agent.model(), Some(&e));
        }
        self.seats[i] = Seat::Here(agent);
    }

    // ------------------------------------------------------------- state ---

    fn push(&mut self, who: Who, text: String, stopped: bool) {
        let id = self.chat.msgs.last().map_or(1, |m| m.id + 1);
        let msg = Msg { id, who, text, at: now(), stopped };
        self.emit(Ev::Msg { msg: view(&msg) });
        self.chat.msgs.push(msg);
        if let Err(e) = self.store.save(&self.chat) {
            self.notice(format!("{}: {e}", tr("المحادثة ماتحفظتش", "The chat was not saved")));
        }
    }

    fn switch_to(&mut self, chat: Chat) {
        self.chat = chat;
        self.queue.clear();
        self.emit_loaded();
        for seat in &mut self.seats {
            // One that has not spoken yet knows nothing of the old chat.
            if let Seat::Here(a) = seat {
                if !a.fresh() {
                    a.reset();
                }
            }
        }
        self.start_agents();
    }

    /// Both start together and ahead of time, so the first answer is quick.
    fn start_agents(&mut self) {
        self.seen = [0; 2];
        self.start(0);
        self.start(1);
    }

    fn start(&mut self, i: usize) {
        if !matches!(&self.seats[i], Seat::Here(a) if !a.alive()) {
            return;
        }
        if let Seat::Here(mut agent) = std::mem::replace(&mut self.seats[i], Seat::Speaking) {
            self.status.set(&agent, agent.model(), None);
            let status = self.status.clone();
            self.seats[i] = Seat::Starting(tokio::spawn(async move {
                let error = agent.start().await.err();
                status.set(&agent, agent.model(), error.as_ref());
                agent
            }));
        }
    }

    // ------------------------------------------------------------ window ---

    fn emit(&self, ev: Ev) {
        let _ = self.app.emit("room", ev);
    }

    fn notice(&self, text: String) {
        self.emit(Ev::Notice { text });
    }

    fn hello(&mut self, system: String) {
        if self.settings.lang.is_empty() {
            self.settings.lang = if system.starts_with("ar") { "ar" } else { "en" }.into();
            lang::set(&self.settings.lang);
        }
        self.emit(Ev::Settings { settings: self.settings.clone() });
        self.emit_chats();
        self.emit_loaded();
        self.status.repeat();
    }

    fn emit_loaded(&self) {
        self.emit(Ev::Loaded { id: self.chat.id.clone(), msgs: self.chat.msgs.iter().map(view).collect() });
    }

    fn emit_chats(&self) {
        self.emit(Ev::Chats { list: self.store.list() });
    }

    fn emit_queue(&self, speaking: Option<usize>) {
        let order = speaking.into_iter().chain(self.queue.iter().copied()).map(|i| AIS[i]).collect();
        self.emit(Ev::Queue { order });
    }
}

/// Models sometimes sign their message even when asked not to.
fn clean<'a>(text: &'a str, name: &str) -> &'a str {
    let t = text.trim();
    for sig in [format!("[{name}]:"), format!("{name}:"), format!("**{name}:**")] {
        if let Some(rest) = t.strip_prefix(sig.as_str()) {
            return rest.trim_start();
        }
    }
    t
}

/// Who was called by name with "@", in the order they were called.
fn mentions(text: &str) -> Vec<usize> {
    let t = text.to_lowercase();
    let first = |names: &[&str]| names.iter().filter_map(|n| t.find(n)).min();
    let claude = first(&["@claude", "@كلود"]);
    let gpt = first(&["@gpt", "@chatgpt", "@شات", "@جي بي تي"]);
    match (claude, gpt) {
        (Some(c), Some(g)) if g < c => vec![1, 0],
        (Some(_), Some(_)) => vec![0, 1],
        (Some(_), None) => vec![0],
        (None, Some(_)) => vec![1],
        (None, None) => vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_pick_who_answers_and_in_which_order() {
        assert_eq!(mentions("ازيكم"), Vec::<usize>::new());
        assert_eq!(mentions("@Claude رأيك؟"), vec![0]);
        assert_eq!(mentions("يا @شات قول"), vec![1]);
        assert_eq!(mentions("@ChatGPT ابدأ وبعدين @كلود"), vec![1, 0]);
        assert_eq!(mentions("me@example.com"), Vec::<usize>::new());
    }

    #[test]
    fn signatures_are_removed() {
        assert_eq!(clean(" [Claude]: أهلا", "Claude"), "أهلا");
        assert_eq!(clean("ChatGPT: hi", "ChatGPT"), "hi");
        assert_eq!(clean("Claude is right", "Claude"), "Claude is right");
    }
}
