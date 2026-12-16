//! The hardware thread: owns the fans, polls them and applies the control policy.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::control::{Action, Controller, Desired, GuardConfig, Notice};
use crate::hw::{FanReading, Hardware, Temps, hand_back};

pub const FAN_PERIOD: Duration = Duration::from_millis(250);
pub const TEMP_PERIOD: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// `seq` increases with every command, so the UI can ignore snapshots older than its wishes.
    Set { fans: Vec<usize>, desired: Desired, seq: u64 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    /// Latest good reading per fan; a failed read keeps the previous one.
    pub fans: Vec<Option<FanReading>>,
    pub desired: Vec<Desired>,
    /// Present only when temperatures were freshly read for this snapshot.
    pub temps: Option<Temps>,
    pub notices: Vec<Notice>,
    pub guard_active: bool,
    /// Highest command `seq` applied before this snapshot was taken.
    pub applied_seq: u64,
    /// Per fan: the last write to it failed.
    pub failing: Vec<bool>,
}

enum Msg {
    Cmd(Command),
    Stop,
}

pub struct Worker {
    tx: Sender<Msg>,
    rx: Receiver<Snapshot>,
    handle: Option<JoinHandle<()>>,
    done: Arc<AtomicBool>,
    /// Fans the thread could not hand back on its way out.
    unrestored: Arc<Mutex<Vec<usize>>>,
}

/// Flips `done` when the thread ends, after the fans were handed back (also on unwind).
struct MarkDone(Arc<AtomicBool>);

impl Drop for MarkDone {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Worker {
    /// `stop` is the process-wide shutdown flag (signals set it): the thread watches it itself,
    /// so the fans are handed back even if the UI thread is stuck.
    pub fn spawn(hw: Box<dyn Hardware>, guard: GuardConfig, stop: Arc<AtomicBool>) -> Worker {
        let (tx, cmd_rx) = mpsc::channel();
        let (snap_tx, rx) = mpsc::channel();
        let done = Arc::new(AtomicBool::new(false));
        let mark = MarkDone(Arc::clone(&done));
        let unrestored = Arc::new(Mutex::new(Vec::new()));
        let owned = Owned { hw, unrestored: Arc::clone(&unrestored) };
        let handle = thread::Builder::new()
            .name("myfan-hw".into())
            .spawn(move || {
                let _mark = mark;
                run(owned, guard, cmd_rx, snap_tx, &stop);
            })
            .expect("spawn the hardware thread");
        Worker { tx, rx, handle: Some(handle), done, unrestored }
    }

    /// Set once the thread has finished and handed the fans back.
    pub fn done_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.done)
    }

    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(Msg::Cmd(cmd));
    }

    pub fn drain(&self) -> Vec<Snapshot> {
        self.rx.try_iter().collect()
    }

    /// Whether the thread is still running (it only stops on shutdown or a crash).
    pub fn is_alive(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }

    /// Asks the thread to stop without waiting; it hands every fan back to auto on its way out.
    pub fn request_stop(&self) {
        let _ = self.tx.send(Msg::Stop);
    }

    /// Stops the thread and waits for it to hand every fan back to auto. Returns the fans it
    /// could not hand back (empty when all is well).
    pub fn shutdown(mut self) -> Vec<usize> {
        self.stop();
        self.unrestored.lock().map(|fans| fans.clone()).unwrap_or_default()
    }

    fn stop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Owns the hardware; dropping it (normal exit or unwind) hands every fan back to auto, with
/// retries, and records any fan that would not go.
struct Owned {
    hw: Box<dyn Hardware>,
    unrestored: Arc<Mutex<Vec<usize>>>,
}

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.hw.can_write() {
            return;
        }
        let failed: Vec<usize> =
            (0..self.hw.fan_count()).filter(|&fan| hand_back(self.hw.as_mut(), fan).is_err()).collect();
        if let Ok(mut slot) = self.unrestored.lock() {
            *slot = failed;
        }
    }
}

struct Poller {
    last_good: Vec<Option<FanReading>>,
    read_ok: Vec<bool>,
    notices: Vec<Notice>,
}

impl Poller {
    /// Fresh readings this tick (None where the read failed); keeps `last_good` up to date.
    fn read_fans(&mut self, hw: &mut dyn Hardware) -> Vec<Option<FanReading>> {
        (0..self.last_good.len())
            .map(|fan| match hw.read_fan(fan) {
                Ok(r) => {
                    self.last_good[fan] = Some(r);
                    self.read_ok[fan] = true;
                    Some(r)
                }
                Err(e) => {
                    if std::mem::replace(&mut self.read_ok[fan], false) {
                        self.notices.push(Notice::ReadFailed(format!("Fan {}: {e:#}", fan + 1)));
                    }
                    None
                }
            })
            .collect()
    }

    /// Writes each action and tells the controller how it went. A failure is announced once
    /// per streak, not on every retry.
    fn apply(&mut self, hw: &mut dyn Hardware, ctl: &mut Controller, actions: Vec<Action>) {
        for action in actions {
            let (fan, result) = match action {
                Action::SetManual { fan, rpm } => (fan, hw.set_manual(fan, rpm)),
                Action::SetAuto { fan } => (fan, hw.set_auto(fan)),
            };
            match result {
                Ok(()) => ctl.write_ok(fan),
                Err(e) => {
                    if ctl.write_failed(fan, Instant::now()) {
                        self.notices.push(Notice::WriteFailed(format!("Fan {}: {e:#}", fan + 1)));
                    }
                }
            }
        }
    }
}

fn run(mut owned: Owned, guard: GuardConfig, rx: Receiver<Msg>, tx: Sender<Snapshot>, stop: &AtomicBool) {
    let hw = owned.hw.as_mut();
    let count = hw.fan_count();
    let writable = hw.can_write();
    let mut ctl = Controller::new(count, guard);
    let mut poll = Poller { last_good: vec![None; count], read_ok: vec![true; count], notices: Vec::new() };

    let readings = poll.read_fans(hw);
    if writable {
        let (actions, notices) = ctl.startup(&readings);
        poll.notices.extend(notices);
        poll.apply(hw, &mut ctl, actions);
    }
    let mut fresh_temps = read_temps(hw, &mut poll);
    let mut applied_seq = 0;
    let mut send = true;
    let mut next_fans = Instant::now() + FAN_PERIOD;
    let mut next_temps = Instant::now() + TEMP_PERIOD;

    loop {
        if send {
            let snapshot = Snapshot {
                fans: poll.last_good.clone(),
                desired: (0..count).map(|fan| ctl.desired(fan)).collect(),
                temps: fresh_temps.take(),
                notices: std::mem::take(&mut poll.notices),
                guard_active: ctl.guard_active(),
                applied_seq,
                failing: (0..count).map(|fan| ctl.failing(fan)).collect(),
            };
            let _ = tx.send(snapshot);
            send = false;
        }

        if stop.load(Ordering::Relaxed) {
            break;
        }
        let wait = next_fans.min(next_temps).saturating_duration_since(Instant::now());
        match rx.recv_timeout(wait) {
            Ok(Msg::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Msg::Cmd(first)) => {
                // Coalesce whatever is queued: the last wish per fan wins.
                let mut latest: Vec<Option<Desired>> = vec![None; count];
                let mut stop = false;
                for msg in std::iter::once(Msg::Cmd(first)).chain(rx.try_iter()) {
                    match msg {
                        Msg::Cmd(Command::Set { fans, desired, seq }) => {
                            applied_seq = applied_seq.max(seq);
                            for fan in fans.into_iter().filter(|&f| f < count) {
                                latest[fan] = Some(desired);
                            }
                        }
                        Msg::Stop => {
                            stop = true;
                            break;
                        }
                    }
                }
                if writable {
                    let now = Instant::now();
                    for (fan, desired) in latest.into_iter().enumerate() {
                        if let Some(desired) = desired {
                            let actions = ctl.request(fan, desired, now);
                            poll.apply(hw, &mut ctl, actions);
                        }
                    }
                    send = true;
                }
                if stop {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
        }

        let now = Instant::now();
        if now >= next_fans {
            let readings = poll.read_fans(hw);
            if writable {
                let (actions, notices) = ctl.on_fans(&readings, now);
                poll.notices.extend(notices);
                poll.apply(hw, &mut ctl, actions);
            }
            next_fans = now + FAN_PERIOD;
            send = true;
        }
        if now >= next_temps {
            fresh_temps = read_temps(hw, &mut poll);
            if writable && let Some(temps) = fresh_temps {
                let (actions, notices) = ctl.on_temps(temps, now);
                poll.notices.extend(notices);
                poll.apply(hw, &mut ctl, actions);
            }
            next_temps = now + TEMP_PERIOD;
            send = true;
        }
    }
    // `owned` drops here and hands every fan back to auto.
}

fn read_temps(hw: &mut dyn Hardware, poll: &mut Poller) -> Option<Temps> {
    match hw.read_temps() {
        Ok(t) => Some(t),
        Err(e) => {
            poll.notices.push(Notice::ReadFailed(format!("temperatures: {e:#}")));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use anyhow::{Result, bail};

    use super::*;
    use crate::hw::{FanMode, SimHardware};

    fn flag() -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }

    fn collect_for(worker: &Worker, how_long: Duration) -> Vec<Snapshot> {
        let end = Instant::now() + how_long;
        let mut all = Vec::new();
        while Instant::now() < end {
            all.extend(worker.drain());
            sleep(Duration::from_millis(20));
        }
        all
    }

    #[test]
    fn worker_applies_commands() {
        let worker = Worker::spawn(Box::new(SimHardware::new(1)), GuardConfig::with_threshold(100.0), flag());
        worker.send(Command::Set { fans: vec![0], desired: Desired::Manual(5000.0), seq: 1 });
        let snaps = collect_for(&worker, Duration::from_millis(800));
        let last = snaps.last().expect("snapshots");
        assert_eq!(last.desired[0], Desired::Manual(5000.0));
        let fan = last.fans[0].expect("fan 0 reading");
        assert_eq!((fan.mode, fan.target), (FanMode::Manual, 5000.0));
        assert_eq!(last.desired[1], Desired::Auto);
        assert_eq!(last.applied_seq, 1);
        worker.shutdown();
    }

    /// Fails every other fan read, never temps.
    struct Flaky {
        reads: usize,
    }

    impl Hardware for Flaky {
        fn fan_count(&self) -> usize {
            1
        }
        fn read_fan(&mut self, _fan: usize) -> Result<FanReading> {
            self.reads += 1;
            if self.reads.is_multiple_of(2) {
                bail!("SMC hiccup");
            }
            Ok(FanReading { actual: 2400.0, min: 2317.0, max: 7826.0, target: 2317.0, mode: FanMode::Auto })
        }
        fn read_temps(&mut self) -> Result<Temps> {
            Ok(Temps { cpu: Some(60.0), gpu: None })
        }
        fn set_manual(&mut self, _fan: usize, _rpm: f32) -> Result<()> {
            Ok(())
        }
        fn set_auto(&mut self, _fan: usize) -> Result<()> {
            Ok(())
        }
        fn can_write(&self) -> bool {
            false
        }
        fn label(&self) -> String {
            "flaky".into()
        }
    }

    #[test]
    fn worker_survives_read_errors() {
        let worker = Worker::spawn(Box::new(Flaky { reads: 0 }), GuardConfig::with_threshold(100.0), flag());
        let snaps = collect_for(&worker, Duration::from_millis(1300));
        assert!(snaps.len() >= 4, "only {} snapshots", snaps.len());
        assert!(snaps.iter().all(|s| s.fans[0].is_some()), "last good reading should stick");
        assert!(snaps.iter().any(|s| s.notices.iter().any(|n| matches!(n, Notice::ReadFailed(_)))));
        assert!(snaps.iter().any(|s| s.temps.is_some()));
        worker.shutdown();
    }

    /// Records every write.
    struct Recorder {
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Hardware for Recorder {
        fn fan_count(&self) -> usize {
            2
        }
        fn read_fan(&mut self, _fan: usize) -> Result<FanReading> {
            Ok(FanReading { actual: 2400.0, min: 2317.0, max: 7826.0, target: 2317.0, mode: FanMode::Auto })
        }
        fn read_temps(&mut self) -> Result<Temps> {
            Ok(Temps::default())
        }
        fn set_manual(&mut self, fan: usize, rpm: f32) -> Result<()> {
            self.log.lock().unwrap().push(format!("manual {fan} {rpm}"));
            Ok(())
        }
        fn set_auto(&mut self, fan: usize) -> Result<()> {
            self.log.lock().unwrap().push(format!("auto {fan}"));
            Ok(())
        }
        fn can_write(&self) -> bool {
            true
        }
        fn label(&self) -> String {
            "recorder".into()
        }
    }

    #[test]
    fn worker_restores_on_shutdown() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let worker =
            Worker::spawn(Box::new(Recorder { log: Arc::clone(&log) }), GuardConfig::with_threshold(100.0), flag());
        worker.send(Command::Set { fans: vec![0, 1], desired: Desired::Manual(4000.0), seq: 1 });
        collect_for(&worker, Duration::from_millis(100));
        worker.shutdown();
        let log = log.lock().unwrap();
        let manual_at = log.iter().position(|l| l == "manual 1 4000").expect("manual write");
        let tail = &log[manual_at..];
        assert!(tail.contains(&"auto 0".to_string()) && tail.contains(&"auto 1".to_string()), "{log:?}");
    }

    #[test]
    fn worker_restores_when_stop_flag_set() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = flag();
        let worker = Worker::spawn(
            Box::new(Recorder { log: Arc::clone(&log) }),
            GuardConfig::with_threshold(100.0),
            stop.clone(),
        );
        worker.send(Command::Set { fans: vec![0, 1], desired: Desired::Manual(4000.0), seq: 1 });
        collect_for(&worker, Duration::from_millis(100));
        // A signal arrives; nobody calls shutdown() (the UI thread may be stuck).
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        collect_for(&worker, Duration::from_millis(600));
        assert!(!worker.is_alive(), "the thread should stop on its own");
        let log = log.lock().unwrap().clone();
        let manual_at = log.iter().position(|l| l == "manual 1 4000").expect("manual write");
        let tail = &log[manual_at..];
        assert!(tail.contains(&"auto 0".to_string()) && tail.contains(&"auto 1".to_string()), "{log:?}");
    }

    /// Takes manual fine, refuses to go back to auto.
    struct Refuser;

    impl Hardware for Refuser {
        fn fan_count(&self) -> usize {
            2
        }
        fn read_fan(&mut self, _fan: usize) -> Result<FanReading> {
            Ok(FanReading { actual: 4000.0, min: 2317.0, max: 7826.0, target: 4000.0, mode: FanMode::Manual })
        }
        fn read_temps(&mut self) -> Result<Temps> {
            Ok(Temps::default())
        }
        fn set_manual(&mut self, _fan: usize, _rpm: f32) -> Result<()> {
            Ok(())
        }
        fn set_auto(&mut self, _fan: usize) -> Result<()> {
            bail!("SMC busy")
        }
        fn can_write(&self) -> bool {
            true
        }
        fn label(&self) -> String {
            "refuser".into()
        }
    }

    /// Reads fine, rejects every write.
    struct ReadOnlySmc;

    impl Hardware for ReadOnlySmc {
        fn fan_count(&self) -> usize {
            1
        }
        fn read_fan(&mut self, _fan: usize) -> Result<FanReading> {
            Ok(FanReading { actual: 2400.0, min: 2317.0, max: 7826.0, target: 2317.0, mode: FanMode::Auto })
        }
        fn read_temps(&mut self) -> Result<Temps> {
            Ok(Temps::default())
        }
        fn set_manual(&mut self, _fan: usize, _rpm: f32) -> Result<()> {
            bail!("SMC said no")
        }
        fn set_auto(&mut self, _fan: usize) -> Result<()> {
            Ok(())
        }
        fn can_write(&self) -> bool {
            true
        }
        fn label(&self) -> String {
            "read-only smc".into()
        }
    }

    #[test]
    fn write_failures_are_reported_once_per_streak() {
        let worker = Worker::spawn(Box::new(ReadOnlySmc), GuardConfig::with_threshold(100.0), flag());
        worker.send(Command::Set { fans: vec![0], desired: Desired::Manual(4000.0), seq: 1 });
        let snaps = collect_for(&worker, Duration::from_millis(3200));
        let notices: Vec<&Notice> = snaps.iter().flat_map(|s| &s.notices).collect();
        let failed = notices.iter().filter(|n| matches!(n, Notice::WriteFailed(_))).count();
        let overridden = notices.iter().filter(|n| matches!(n, Notice::Overridden { .. })).count();
        assert_eq!((failed, overridden), (1, 0), "{notices:?}");
        assert!(snaps.last().expect("snapshots").failing[0]);
        worker.shutdown();
    }

    #[test]
    fn worker_reports_failed_restore() {
        let worker = Worker::spawn(Box::new(Refuser), GuardConfig::with_threshold(100.0), flag());
        collect_for(&worker, Duration::from_millis(100));
        assert_eq!(worker.shutdown(), vec![0, 1]);
    }

    #[test]
    fn worker_coalesces_command_floods() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let worker =
            Worker::spawn(Box::new(Recorder { log: Arc::clone(&log) }), GuardConfig::with_threshold(100.0), flag());
        for step in 0..50 {
            worker.send(Command::Set {
                fans: vec![0],
                desired: Desired::Manual(3000.0 + step as f32 * 10.0),
                seq: step + 1,
            });
        }
        collect_for(&worker, Duration::from_millis(100));
        worker.shutdown();
        let log = log.lock().unwrap();
        let writes = log.iter().filter(|l| l.starts_with("manual 0")).count();
        assert!(writes < 50, "{writes} writes for 50 commands");
        assert!(log.contains(&"manual 0 3490".to_string()), "{log:?}");
    }
}
