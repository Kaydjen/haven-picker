//! One window for one instance: a second start hands its page to the first and ends.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use interprocess::local_socket::{
    GenericNamespaced, Listener, ListenerOptions, Name, Stream, ToNsName, prelude::*,
};

/// How long a running window gets to answer before it counts as hung.
const ANSWER: Duration = Duration::from_secs(2);
const MAX_PAGE_BYTES: u64 = 64;

/// Sent in place of a page: the window is asked to close. Not the name of a page.
pub const CLOSE: &str = "close-window";

fn name(socket: &str) -> std::io::Result<Name<'_>> {
    socket.to_ns_name::<GenericNamespaced>()
}

/// What a start found.
pub enum Claim {
    /// A window is open and has been told the page.
    Told,
    /// This process is the window. `None` when the socket cannot be had: the window then opens
    /// without guarding against a second one.
    Window(Option<Guard>),
}

pub struct Guard {
    listener: Listener,
    socket: String,
}

/// Tells a running window to come forward, or claims the socket. A socket left by a window that
/// no longer answers is taken over.
pub fn claim(socket: &str, page: &str) -> Claim {
    if tell(socket, page) {
        return Claim::Told;
    }
    let listener = name(socket).and_then(|n| {
        ListenerOptions::new()
            .name(n)
            .try_overwrite(true)
            .create_sync()
    });
    match listener {
        Ok(listener) => Claim::Window(Some(Guard {
            listener,
            socket: socket.to_owned(),
        })),
        // Another start may have taken it in between.
        Err(_) if tell(socket, page) => Claim::Told,
        Err(_) => Claim::Window(None),
    }
}

fn tell(socket: &str, page: &str) -> bool {
    let (done, answer) = mpsc::channel();
    let (socket, page) = (socket.to_owned(), page.to_owned());
    let asked = thread::Builder::new()
        .name("settings-ask".into())
        .spawn(move || {
            let ask = || -> std::io::Result<String> {
                let stream = Stream::connect(name(&socket)?)?;
                // Windows lets only the program in front, or one it names, come forward.
                #[cfg(windows)]
                haven_shell::pass_foreground();
                (&stream).write_all(format!("{page}\n").as_bytes())?;
                let mut reply = String::new();
                BufReader::new((&stream).take(MAX_PAGE_BYTES)).read_line(&mut reply)?;
                Ok(reply)
            };
            let _ = done.send(ask().is_ok_and(|reply| reply.trim() == "ok"));
        });
    asked.is_ok() && answer.recv_timeout(ANSWER).unwrap_or(false)
}

/// Asks the window of `socket` to close. `true` only when it is certain that no window is there;
/// after asking one, call again to see whether it has gone.
pub fn close(socket: &str) -> bool {
    let (done, answer) = mpsc::channel();
    let socket = socket.to_owned();
    let asked = thread::Builder::new()
        .name("settings-close".into())
        .spawn(move || {
            let gone = match name(&socket).and_then(Stream::connect) {
                Ok(stream) => {
                    let _ = (&stream).write_all(format!("{CLOSE}\n").as_bytes());
                    let mut reply = String::new();
                    let _ = BufReader::new((&stream).take(MAX_PAGE_BYTES)).read_line(&mut reply);
                    false
                }
                Err(e) => matches!(
                    e.kind(),
                    ErrorKind::NotFound | ErrorKind::ConnectionRefused
                ),
            };
            let _ = done.send(gone);
        });
    asked.is_ok() && answer.recv_timeout(ANSWER).unwrap_or(false)
}

/// Listens until it is dropped.
pub struct Server {
    stop: Arc<AtomicBool>,
    socket: String,
    thread: Option<JoinHandle<()>>,
}

impl Guard {
    /// Calls `page` with what each later start asks for; the word may be empty.
    pub fn serve(self, page: impl Fn(&str) + Send + 'static) -> std::io::Result<Server> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let listener = self.listener;
        let thread = thread::Builder::new()
            .name("settings-socket".into())
            .spawn(move || {
                loop {
                    let conn = listener.accept();
                    if stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = conn else {
                        thread::sleep(Duration::from_millis(50));
                        continue;
                    };
                    let mut line = String::new();
                    let read = BufReader::new((&stream).take(MAX_PAGE_BYTES)).read_line(&mut line);
                    if read.is_ok_and(|n| n > 0) {
                        page(line.trim());
                        let _ = (&stream).write_all(b"ok\n");
                    }
                }
            })?;
        Ok(Server {
            stop,
            socket: self.socket,
            thread: Some(thread),
        })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocked `accept`; without it the thread ends with the process.
        if name(&self.socket).and_then(Stream::connect).is_ok()
            && let Some(thread) = self.thread.take()
        {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_start_hands_over_its_page_and_a_closed_window_frees_the_socket() {
        let socket = format!("haven-settings-test-{}", std::process::id());
        let Claim::Window(Some(guard)) = claim(&socket, "") else {
            panic!("the first start is the window");
        };
        let (got, asked) = mpsc::channel();
        let server = guard
            .serve(move |page| got.send(page.to_owned()).unwrap())
            .unwrap();
        assert!(matches!(claim(&socket, "look"), Claim::Told));
        assert_eq!(asked.recv_timeout(ANSWER).unwrap(), "look");
        assert!(matches!(claim(&socket, ""), Claim::Told));
        assert_eq!(asked.recv_timeout(ANSWER).unwrap(), "");
        assert!(!close(&socket), "the window is still there");
        assert_eq!(asked.recv_timeout(ANSWER).unwrap(), CLOSE);
        drop(server);
        assert!(close(&socket), "no window");
        assert!(matches!(claim(&socket, ""), Claim::Window(Some(_))));
    }
}
