//! Terminals made of sockets, for tests of what the app does with one. A
//! sandbox that gives out no real terminals still runs them.

use std::io::{Read, Write};
use std::os::fd::{OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtyPair, PtySize, SlavePty};

type Killer = Arc<Mutex<Option<Box<dyn ChildKiller + Send + Sync>>>>;

#[derive(Default)]
pub(super) struct SocketPty {
    /// The shell runs something in front.
    pub busy: Arc<AtomicBool>,
}

impl portable_pty::PtySystem for SocketPty {
    fn openpty(&self, _: PtySize) -> Result<PtyPair> {
        let (ours, theirs) = UnixStream::pair()?;
        let command = Killer::default();
        Ok(PtyPair {
            slave: Box::new(Slave {
                socket: theirs,
                command: command.clone(),
            }),
            master: Box::new(Master {
                socket: ours,
                command,
                busy: self.busy.clone(),
            }),
        })
    }
}

struct Slave {
    socket: UnixStream,
    command: Killer,
}

impl SlavePty for Slave {
    fn spawn_command(&self, builder: CommandBuilder) -> Result<Box<dyn Child + Send + Sync>> {
        let argv = builder.get_argv();
        let end = || Ok::<_, std::io::Error>(OwnedFd::from(self.socket.try_clone()?));
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .stdin(end()?)
            .stdout(end()?)
            .stderr(end()?);
        if let Some(folder) = builder.get_cwd() {
            command.current_dir(folder);
        }
        let child = command.spawn()?;
        // Ctrl+C ends a command; a shell only drops the line being typed.
        if argv.len() > 1 {
            *self.command.lock().expect("the killer") = Some(child.clone_killer());
        }
        Ok(Box::new(child))
    }
}

struct Master {
    socket: UnixStream,
    command: Killer,
    busy: Arc<AtomicBool>,
}

impl MasterPty for Master {
    fn resize(&self, _: PtySize) -> Result<()> {
        Ok(())
    }

    fn get_size(&self) -> Result<PtySize> {
        Ok(PtySize::default())
    }

    fn try_clone_reader(&self) -> Result<Box<dyn Read + Send>> {
        Ok(Box::new(self.socket.try_clone()?))
    }

    fn take_writer(&self) -> Result<Box<dyn Write + Send>> {
        Ok(Box::new(Typing {
            socket: self.socket.try_clone().context("a second handle")?,
            command: self.command.clone(),
            line: Vec::new(),
        }))
    }

    fn process_group_leader(&self) -> Option<i32> {
        self.busy.load(Ordering::Relaxed).then_some(1)
    }

    fn as_raw_fd(&self) -> Option<RawFd> {
        None
    }

    fn tty_name(&self) -> Option<PathBuf> {
        None
    }
}

/// Sends whole lines, as a terminal does.
struct Typing {
    socket: UnixStream,
    command: Killer,
    line: Vec<u8>,
}

impl Write for Typing {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        for byte in bytes {
            match byte {
                b'\r' => {
                    self.line.push(b'\n');
                    self.socket.write_all(&std::mem::take(&mut self.line))?;
                }
                0x03 => {
                    self.line.clear();
                    if let Some(command) = self.command.lock().expect("the killer").as_mut() {
                        command.kill()?;
                    }
                }
                byte => self.line.push(*byte),
            }
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
