//! Reading and writing files of layouts and references without holding up the interface.

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender, channel, sync_channel},
    },
    thread::JoinHandle,
    time::Duration,
};

use crate::{layout::Layout, live::wait_until, reference::Outcome, workspace::Refused};

/// Requests that may wait for their turn.
const WAITING: usize = 8;

pub enum Transfer {
    /// Name, layout and what was left out as invalid.
    Imported(Result<(String, Layout, Vec<String>), String>),
    Exported(Result<(), String>),
    Reference(Outcome),
}

/// One file that was asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub id: u64,
    pub path: PathBuf,
}

type Job = Box<dyn FnOnce() -> Transfer + Send>;

/// Does one transfer after the other. Two exports to the same file therefore never mix, and the
/// later one stays.
pub struct Transfers {
    jobs: Option<SyncSender<Job>>,
    results: Receiver<Transfer>,
    /// Requests without a result so far, oldest first.
    pending: VecDeque<Request>,
    /// Requests so far.
    count: u64,
    cancelled: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Transfers {
    /// `wake` is called after every transfer.
    pub fn new(wake: impl Fn() + Send + 'static) -> Self {
        let (jobs, waiting) = sync_channel::<Job>(WAITING);
        let (sender, results) = channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker = std::thread::spawn({
            let cancelled = Arc::clone(&cancelled);
            move || {
                for job in waiting {
                    if cancelled.load(Ordering::Acquire) || sender.send(job()).is_err() {
                        return;
                    }
                    wake();
                }
            }
        });
        Self {
            jobs: Some(jobs),
            results,
            pending: VecDeque::new(),
            count: 0,
            cancelled,
            worker: Some(worker),
        }
    }

    pub fn start(
        &mut self,
        path: PathBuf,
        job: impl FnOnce() -> Transfer + Send + 'static,
    ) -> Result<(), Refused> {
        let sent = self.jobs.as_ref().map(|jobs| jobs.try_send(Box::new(job)));
        if !matches!(sent, Some(Ok(()))) {
            return Err("Other files are still being read or written");
        }
        self.count += 1;
        self.pending.push_back(Request {
            id: self.count,
            path,
        });
        Ok(())
    }

    /// The next outcome, and the file it is about.
    pub fn poll(&mut self) -> Option<(PathBuf, Transfer)> {
        let result = self.results.try_recv().ok()?;
        // They are done in the order of the requests.
        let request = self.pending.pop_front()?;
        Some((request.path, result))
    }

    pub fn pending(&self) -> impl Iterator<Item = &Request> {
        self.pending.iter()
    }

    pub fn is_idle(&self) -> bool {
        self.pending.is_empty()
    }

    /// Drops what still waits, and ends once the current transfer is complete. Returns whether
    /// that happened within `limit`.
    pub fn finish(&mut self, limit: Duration) -> bool {
        self.cancelled.store(true, Ordering::Release);
        self.jobs = None;
        let worker = self.worker.as_ref();
        wait_until(limit, || worker.is_none_or(JoinHandle::is_finished))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Sender;

    use super::*;
    use crate::{
        document::{export, import_file, write},
        layout::builtin,
    };

    fn exporting(path: PathBuf, layout: &'static str, gate: Receiver<()>) -> Job {
        Box::new(move || {
            // The thread may be put to sleep at any point before it writes.
            let _ = gate.recv_timeout(Duration::from_secs(5));
            let text = export(layout, &builtin(layout).unwrap());
            let written = write(&path, &text);
            Transfer::Exported(written.map_err(|error| error.to_string()))
        })
    }

    fn collect(transfers: &mut Transfers, count: usize) -> usize {
        let mut done = 0;
        wait_until(Duration::from_secs(5), || {
            while transfers.poll().is_some() {
                done += 1;
            }
            done == count
        });
        done
    }

    fn gates() -> ([Sender<()>; 2], [Receiver<()>; 2]) {
        let ((a, first), (b, second)) = (channel(), channel());
        ([a, b], [first, second])
    }

    #[test]
    fn the_later_export_to_a_file_stays() {
        let folder = std::env::temp_dir().join(format!("klangbild-exports-{}", std::process::id()));
        let path = folder.join("layout.json");
        let mut transfers = Transfers::new(|| {});
        let ([release_first, release_second], [first, second]) = gates();
        transfers
            .start(path.clone(), exporting(path.clone(), "Stereo", first))
            .unwrap();
        transfers
            .start(path.clone(), exporting(path.clone(), "Metering", second))
            .unwrap();
        // The second one could go ahead while the first one is held up.
        release_second.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        release_first.send(()).unwrap();
        assert_eq!(collect(&mut transfers, 2), 2, "both report their outcome");
        assert!(transfers.is_idle());
        assert_eq!(import_file(&path).unwrap().0, "Metering");
        let files = std::fs::read_dir(&folder).unwrap().count();
        assert_eq!(files, 1, "nothing temporary is left");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn the_end_completes_one_transfer_and_drops_the_rest() {
        let folder = std::env::temp_dir().join(format!("klangbild-ending-{}", std::process::id()));
        let mut transfers = Transfers::new(|| {});
        let ([release, _keep], [first, second]) = gates();
        let paths = ["first.json", "second.json"].map(|name| folder.join(name));
        transfers
            .start(
                paths[0].clone(),
                exporting(paths[0].clone(), "Stereo", first),
            )
            .unwrap();
        transfers
            .start(
                paths[1].clone(),
                exporting(paths[1].clone(), "Metering", second),
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !transfers.finish(Duration::from_millis(20)),
            "still writing"
        );
        release.send(()).unwrap();
        assert!(transfers.finish(Duration::from_secs(5)));
        assert_eq!(paths.map(|path| path.exists()), [true, false]);
        assert!(transfers.start("/late".into(), || unreachable!()).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn requests_are_bounded() {
        let mut transfers = Transfers::new(|| {});
        let ([_release, _keep], [first, _second]) = gates();
        transfers
            .start(
                "/nowhere".into(),
                exporting("/nowhere".into(), "Stereo", first),
            )
            .unwrap();
        let nothing = || Transfer::Exported(Err(String::new()));
        let accepted = (0..100).filter(|_| transfers.start("/nothing".into(), nothing).is_ok());
        assert!(accepted.count() <= WAITING + 1);
    }
}
