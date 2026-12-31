use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use keel_core::prelude::*;
use keel_stream::{StreamBytes, StreamCmd, StreamStatus, StreamTlm};

use crate::channel::{random, Proved, Sealed, LONGEST};

const HELLO: &[u8; 8] = b"KEEL-ST1";
const PROOF: &str = "keel secure tcp";
/// How long to wait for the other side to answer, or to take what's sent.
const PATIENCE: Duration = Duration::from_secs(2);
/// If nothing has arrived for this long, the other side is gone. Several `Alive` fit in it.
const SILENCE: Duration = Duration::from_secs(15);
/// Between attempts to connect.
const PAUSE: Duration = Duration::from_secs(1);

events! {
    pub enum SecureTcpEvent {
        Cmd(StreamCmd) to self,
        /// Someone sent this port bytes for the other side.
        Write(StreamBytes) to self,
        Opened(Writer),
        /// The other side sent these bytes.
        Read(Vec<u8>),
        /// The connection ended, or couldn't be made, and why.
        Closed(String),
        /// Never happens, because the thread that reads keeps trying.
        Stopped,
        /// Shows the other side that this one is still there.
        Alive every 5 s,
    }
}

/// Which of the two programs this is. One of each has to be running.
pub enum Side {
    /// Waits for the other to connect.
    Listen { port: u16 },
    /// Connects to one that listens, such as `192.168.1.50:3234`, and again if it's lost.
    Connect { address: String },
}

/// A TCP connection to a program that has the same key. Unlike `Udp`, nothing gets lost on the way while
/// it's open. Each `StreamBytes` arrives whole, and can have up to 65,535 bytes.
///
/// One connection at a time: another one waits until the first is gone.
pub struct SecureTcp {
    /// Who gets the bytes that arrive, as `StreamBytes`, and hears when the port opens or closes, as
    /// `StreamStatus`.
    pub to: NodeId,
    /// Both sides need the same. Make it long and random.
    pub key: String,
    pub side: Side,
}

impl Component for SecureTcp {
    type Event = SecureTcpEvent;
    type Params = ();
    type Tlm = StreamTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let to = self.to;
        let mut writer: Option<Writer> = None;
        let mut reader = Reader { key: self.key, side: self.side, listener: None, open: None };
        let _source = ctx.source(move || Ok(reader.next()), SecureTcpEvent::Stopped);

        while let Some(event) = ctx.next().await {
            match event {
                SecureTcpEvent::Opened(new) => {
                    tlm!(ctx, status = format!("open, {}", new.other_side));
                    writer = Some(new);
                    send!(ctx, to, StreamStatus { open: true });
                }
                SecureTcpEvent::Read(data) => {
                    tlm!(ctx, received += data.len() as u64);
                    send!(ctx, to, StreamBytes { data });
                }
                SecureTcpEvent::Closed(why) => {
                    tlm!(ctx, status = why);
                    if writer.take().is_some() {
                        send!(ctx, to, StreamStatus { open: false });
                    }
                }
                SecureTcpEvent::Write(StreamBytes { data }) => {
                    let size = data.len() as u64;
                    if size > LONGEST as u64 {
                        log!(ctx, WARN, "Can't send {size} bytes: the most is {LONGEST}");
                    }
                    let is_sent = writer.as_mut().is_some_and(|writer| writer.send(data));
                    if is_sent {
                        tlm!(ctx, sent += size);
                    } else {
                        tlm!(ctx, unsent += size);
                    }
                }
                SecureTcpEvent::Alive => {
                    if let Some(writer) = &mut writer {
                        writer.send(Vec::new());
                    }
                }
                SecureTcpEvent::Cmd(StreamCmd::Reopen) => {
                    if let Some(writer) = &writer {
                        writer.close();
                    }
                }
                SecureTcpEvent::Stopped => {}
            }
        }
    }
}

/// The end of an open connection that the component writes to.
pub struct Writer {
    /// Shared with the reader, because an ESP32 can't make a second handle with `try_clone`.
    stream: Arc<TcpStream>,
    sealed: Sealed,
    other_side: String,
}

impl Writer {
    /// Whether it was sent. If only a part was, the other side can't read on, so the connection ends.
    fn send(&mut self, data: Vec<u8>) -> bool {
        match self.sealed.send(&mut &*self.stream, data) {
            Ok(()) => true,
            // Too long, so nothing was sent.
            Err(error) if error.kind() == ErrorKind::InvalidInput => false,
            Err(_) => {
                self.close();
                false
            }
        }
    }

    /// The reader notices, and says that it's closed.
    fn close(&self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// Connects, and then reads, on a thread of its own because both can take long.
struct Reader {
    key: String,
    side: Side,
    /// Once it listens.
    listener: Option<TcpListener>,
    /// While it's connected.
    open: Option<(Arc<TcpStream>, Sealed)>,
}

impl Reader {
    /// Waits for the next thing to happen.
    fn next(&mut self) -> SecureTcpEvent {
        let Some((stream, sealed)) = &mut self.open else {
            return self.open().unwrap_or_else(|why| {
                thread::sleep(PAUSE);
                SecureTcpEvent::Closed(why)
            });
        };
        loop {
            match sealed.receive(&mut &**stream, 0..=LONGEST) {
                // It only shows that the other side is there.
                Ok(data) if data.is_empty() => {}
                Ok(data) => return SecureTcpEvent::Read(data),
                Err(why) => {
                    self.open = None;
                    return SecureTcpEvent::Closed(why);
                }
            }
        }
    }

    /// Makes a connection, if the other side has the key.
    fn open(&mut self) -> Result<SecureTcpEvent, String> {
        let mut stream = self.connect()?;
        let set_up = || {
            stream.set_nodelay(true)?;
            stream.set_read_timeout(Some(PATIENCE))?;
            stream.set_write_timeout(Some(PATIENCE))?;
            stream.peer_addr()
        };
        let other_side = set_up().map_err(|error: io::Error| error.to_string())?;

        let random = random()?;
        let proved = match self.side {
            Side::Listen { .. } => {
                Proved::accept(&mut stream, HELLO, PROOF, &self.key, random, "")?
            }
            Side::Connect { .. } => {
                Proved::start(&mut stream, HELLO, PROOF, &self.key, random)?.0
            }
        };
        let from_listener = Sealed::new(&proved, "keel encrypt from listener", "keel from listener");
        let from_caller = Sealed::new(&proved, "keel encrypt from caller", "keel from caller");
        let (receive, send) = match self.side {
            Side::Listen { .. } => (from_caller, from_listener),
            Side::Connect { .. } => (from_listener, from_caller),
        };
        stream.set_read_timeout(Some(SILENCE)).map_err(|error| error.to_string())?;
        let stream = Arc::new(stream);
        self.open = Some((stream.clone(), receive));
        let other_side = other_side.to_string();
        Ok(SecureTcpEvent::Opened(Writer { stream, sealed: send, other_side }))
    }

    fn connect(&mut self) -> Result<TcpStream, String> {
        match &self.side {
            Side::Connect { address } => {
                let connect = || {
                    let found = address.to_socket_addrs()?.next().ok_or(ErrorKind::NotFound)?;
                    TcpStream::connect_timeout(&found, PATIENCE)
                };
                connect().map_err(|error: io::Error| format!("can't reach {address}: {error}"))
            }
            Side::Listen { port } => {
                let listener = match self.listener.take() {
                    Some(listener) => Ok(listener),
                    None => TcpListener::bind((Ipv4Addr::UNSPECIFIED, *port)),
                };
                let accept = || {
                    let listener = self.listener.insert(listener?);
                    listener.accept().map(|(stream, _)| stream)
                };
                accept().map_err(|error| format!("can't listen on port {port}: {error}"))
            }
        }
    }
}
