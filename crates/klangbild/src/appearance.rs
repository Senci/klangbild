//! Desktop portal: colour scheme, reduced motion and file dialogs.
//!
//! Nothing here may block the interface, so every call runs on its own thread.

use std::{
    ffi::OsString,
    future::poll_fn,
    os::unix::ffi::OsStringExt as _,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{Receiver, channel},
    },
    task::{Poll, Waker},
    thread::JoinHandle,
    time::Duration,
};

use ashpd::desktop::{
    file_chooser::{FileFilter, SelectedFiles},
    settings::{ColorScheme, ReducedMotion, Settings},
};
use eframe::egui::{Context, Theme};
use futures_lite::{StreamExt as _, future::block_on};

use crate::live::wait_until;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Desktop {
    /// `None` if the desktop states no preference or has no settings portal.
    pub theme: Option<Theme>,
    pub reduced_motion: bool,
}

#[derive(Clone, Copy)]
enum Change {
    Scheme(ColorScheme),
    Motion(ReducedMotion),
}

fn apply(desktop: &mut Desktop, change: Change) {
    match change {
        Change::Scheme(scheme) => {
            desktop.theme = match scheme {
                ColorScheme::PreferDark => Some(Theme::Dark),
                ColorScheme::PreferLight => Some(Theme::Light),
                ColorScheme::NoPreference => None,
            }
        }
        Change::Motion(motion) => desktop.reduced_motion = motion == ReducedMotion::ReducedMotion,
    }
}

/// Follows the desktop's preferences and shows its dialogs, on threads of its own.
#[derive(Default)]
pub struct Portal {
    desktop: Arc<Mutex<Desktop>>,
    stop: Arc<Stop>,
    threads: Vec<JoinHandle<()>>,
}

impl Portal {
    pub fn watch(ctx: Context) -> Self {
        let mut portal = Self::default();
        let target = Arc::clone(&portal.desktop);
        portal.spawn(move |stop| {
            let update = |change| {
                let mut desktop = target.lock().expect("never poisoned");
                let before = *desktop;
                apply(&mut desktop, change);
                if *desktop != before {
                    ctx.request_repaint();
                }
            };
            keep_following(stop, || follow(&update));
        });
        portal
    }

    pub fn desktop(&self) -> Desktop {
        *self.desktop.lock().expect("never poisoned")
    }

    /// Shows the desktop's dialog for opening a file, or for saving one if `save_as` names it.
    pub fn choose_file(
        &mut self,
        ctx: Context,
        title: &'static str,
        save_as: Option<String>,
    ) -> Receiver<Chosen> {
        let (sender, receiver) = channel();
        self.spawn(move |stop| {
            if let Some(chosen) = stop.run(dialog(title, save_as)) {
                // The dialog may outlive the request for it.
                let _ = sender.send(chosen);
                ctx.request_repaint();
            }
        });
        receiver
    }

    fn spawn(&mut self, work: impl FnOnce(&Stop) + Send + 'static) {
        self.threads.retain(|thread| !thread.is_finished());
        let stop = Arc::clone(&self.stop);
        self.threads.push(std::thread::spawn(move || work(&stop)));
    }

    /// Ends all threads. Returns whether they ended within `limit`.
    pub fn close(&mut self, limit: Duration) -> bool {
        self.stop.set();
        wait_until(limit, || self.threads.iter().all(JoinHandle::is_finished))
    }
}

/// Interrupts futures and pauses on other threads.
#[derive(Default)]
struct Stop {
    /// Whether it is over, and who has to know.
    state: Mutex<(bool, Vec<Waker>)>,
    changed: Condvar,
}

impl Stop {
    fn set(&self) {
        let mut state = self.state.lock().expect("never poisoned");
        state.0 = true;
        state.1.drain(..).for_each(Waker::wake);
        self.changed.notify_all();
    }

    /// Runs a future to its end, or returns `None` if it was interrupted.
    fn run<T>(&self, future: impl Future<Output = T>) -> Option<T> {
        let stopped = poll_fn(|context| {
            let mut state = self.state.lock().expect("never poisoned");
            if state.0 {
                return Poll::Ready(None);
            }
            let known = state.1.iter().any(|it| it.will_wake(context.waker()));
            if !known {
                state.1.push(context.waker().clone());
            }
            Poll::Pending
        });
        block_on(futures_lite::future::or(stopped, async {
            Some(future.await)
        }))
    }

    /// Returns `false` if the pause was interrupted.
    fn pause(&self, time: Duration) -> bool {
        let state = self.state.lock().expect("never poisoned");
        let waited = self
            .changed
            .wait_timeout_while(state, time, |state| !state.0);
        !waited.expect("never poisoned").0.0
    }
}

/// Starts over whenever the portal goes away, with growing pauses. An error or the end of the
/// stream keeps the last known preference.
fn keep_following<T, E, F: Future<Output = Result<T, E>>>(stop: &Stop, follow: impl Fn() -> F) {
    let shortest = Duration::from_secs(2);
    let mut wait = shortest;
    while let Some(result) = stop.run(follow()) {
        if result.is_ok() {
            wait = shortest;
        }
        if !stop.pause(wait) {
            return;
        }
        wait = (wait * 2).min(Duration::from_secs(300));
    }
}

async fn follow(update: &impl Fn(Change)) -> ashpd::Result<()> {
    let settings = Settings::new().await?;
    // Subscribe before reading, so that no change falls in between.
    let schemes = settings.receive_color_scheme_changed().await?;
    let motions = settings.receive_reduced_motion_changed().await?;
    update(Change::Scheme(settings.color_scheme().await?));
    if let Ok(motion) = settings.reduced_motion().await {
        update(Change::Motion(motion));
    }
    let mut changes = Box::pin(futures_lite::stream::or(
        schemes.map(Change::Scheme),
        motions.map(Change::Motion),
    ));
    while let Some(change) = changes.next().await {
        update(change);
    }
    Ok(())
}

/// `Ok(None)` means the user cancelled.
pub type Chosen = Result<Option<PathBuf>, String>;

async fn dialog(title: &'static str, save_as: Option<String>) -> Chosen {
    let request = match &save_as {
        Some(name) => {
            let filter = FileFilter::new("Klangbild layout").glob("*.json");
            let request = SelectedFiles::save_file().title(title);
            let request = request.current_name(name.as_str()).filter(filter);
            request.send().await
        }
        None => SelectedFiles::open_file().title(title).send().await,
    };
    let files = match request.and_then(|request| request.response()) {
        Ok(files) => files,
        Err(ashpd::Error::Response(_)) => return Ok(None),
        Err(error) => return Err(format!("No file dialog is available: {error}")),
    };
    let address = files.uris().first();
    Ok(address.and_then(|uri| parse_path(uri.as_str())))
}

/// Accepts what people paste: quoted paths, `file://` addresses and `~`.
pub fn parse_path(text: &str) -> Option<PathBuf> {
    let text = text.trim().trim_matches(['"', '\'']);
    if text.is_empty() {
        return None;
    }
    if let Some(encoded) = text.strip_prefix("file://") {
        return Some(PathBuf::from(OsString::from_vec(percent_decode(encoded))));
    }
    if let Some(rest) = text.strip_prefix("~/") {
        let home = std::env::var_os("HOME")?;
        return Some(Path::new(&home).join(rest));
    }
    Some(PathBuf::from(text))
}

fn percent_decode(text: &str) -> Vec<u8> {
    let mut rest = text.as_bytes();
    let mut decoded = Vec::with_capacity(rest.len());
    while let [first, tail @ ..] = rest {
        let digits = tail.get(..2).filter(|_| *first == b'%');
        let value = digits
            .and_then(|digits| std::str::from_utf8(digits).ok())
            .and_then(|digits| u8::from_str_radix(digits, 16).ok());
        decoded.push(value.unwrap_or(*first));
        rest = if value.is_some() { &tail[2..] } else { tail };
    }
    decoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_changes_reduce_to_the_latest_preference() {
        let mut desktop = Desktop::default();
        apply(&mut desktop, Change::Scheme(ColorScheme::PreferLight));
        assert_eq!(desktop.theme, Some(Theme::Light));
        apply(&mut desktop, Change::Motion(ReducedMotion::ReducedMotion));
        assert!(desktop.reduced_motion);
        apply(&mut desktop, Change::Scheme(ColorScheme::NoPreference));
        assert_eq!(desktop.theme, None);
        assert!(desktop.reduced_motion);
    }

    #[test]
    fn the_watcher_ends_while_it_listens_and_while_it_pauses() {
        use std::future::{pending, ready};
        // Listening to a portal that never says anything.
        let mut portal = Portal::default();
        portal.spawn(|stop| keep_following(stop, pending::<Result<(), ()>>));
        // Waiting before the next attempt, because there is no portal.
        portal.spawn(|stop| keep_following(stop, || ready(Err::<(), ()>(()))));
        // A dialog that is still open.
        portal.spawn(|stop| assert_eq!(stop.run(pending::<()>()), None));
        std::thread::sleep(Duration::from_millis(100));
        let running = portal.threads.iter().all(|thread| !thread.is_finished());
        assert!(running, "they run until told to stop");
        assert!(portal.close(Duration::from_secs(1)));
        // What starts after the end does nothing.
        portal.spawn(|stop| assert!(!stop.pause(Duration::from_secs(60))));
        assert!(portal.close(Duration::from_secs(1)));
    }

    #[test]
    fn pasted_paths_are_understood() {
        let path = |text| parse_path(text).unwrap();
        assert_eq!(path(" /a/b c.wav\n"), Path::new("/a/b c.wav"));
        assert_eq!(path("'/a/b.wav'"), Path::new("/a/b.wav"));
        assert_eq!(path("file:///a/b.wav"), Path::new("/a/b.wav"));
        assert_eq!(
            path("file:///a/50%25%20%C3%BC.wav"),
            Path::new("/a/50% \u{fc}.wav")
        );
        assert_eq!(path("/a/50%25.wav"), Path::new("/a/50%25.wav"));
        assert!(path("~/b.wav").is_absolute());
        assert_eq!(parse_path("  "), None);
    }
}
